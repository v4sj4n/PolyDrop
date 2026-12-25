//! `polydropd`, the PolyDrop background service.
//!
//! One user process without root. It owns every transfer, and the desktop app and
//! the `polydrop` command talk to it over the session D-Bus.

mod airdrop;
mod bus;
mod config;
mod history;
mod quickshare;
mod service;
mod state;
mod visibility;

use std::path::Path;

use anyhow::{Context, Result};
use futures_util::StreamExt;
use polydrop_dbus::{PATH, SERVICE};
use rqs_lib::PartFile;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::bus::{Bus, Signals};
use crate::config::ConfigFile;
use crate::history::History;
use crate::quickshare::QuickShare;
use crate::service::{Command, Service, Shared};
use crate::state::State;

/// Only the engine’s transport diagnostics omit device names, filenames and codes.
/// Use `RUST_LOG=info,rqs_lib=debug` to look for a problem in the engine.
const DEFAULT_LOG: &str = "info,rqs_lib=off,rqs_lib::transport=info";
/// Adds every device with its protocol and address, and why one is not listed.
const DEBUG_LOG: &str = "info,polydropd=debug,rqs_lib=off,rqs_lib::transport=info";
const USAGE: &str = "Usage: polydropd [--debug]

  --debug  Log devices, their protocols and transfers. This includes device names.";

#[tokio::main]
async fn main() -> Result<()> {
    let mut log = DEFAULT_LOG;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--debug" => log = DEBUG_LOG,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => anyhow::bail!("Unknown option {other}.\n{USAGE}"),
        }
    }
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| log.into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();

    let dirs = directories::BaseDirs::new().context("This user has no home folder")?;
    let (config_file, config) = ConfigFile::load(dirs.config_dir().join("polydrop/config.toml"));
    if let Some(problem) = config_file.problem() {
        warn!("{problem}. The default settings apply.");
    }
    let history_file = dirs.state_dir().unwrap_or(dirs.data_local_dir());
    let history = History::load(history_file.join("polydrop/history.json"));

    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;

    let (quick_share, events) = QuickShare::start(&config).await?;
    let port = config.port;
    let download_dir = config.download_dir();
    let mut initial = State::new(config, rqs_lib::device_name());
    if let Some(reason) = airdrop::previous_failure() {
        initial.airdrop_status = reason.into();
    }
    let state = Shared::new(initial);
    let (commands, receiver) = mpsc::channel(16);

    let connection = zbus::connection::Builder::session()
        .serve_at(PATH, Bus::new(state.clone(), commands.clone()))
        .name(SERVICE)
        .build()
        .await
        .context("Cannot start on the session D-Bus. Is polydropd already running?")?;
    let signals = Signals::new(connection.object_server().interface(PATH).await?);
    tokio::spawn(watch_clients(connection.clone(), commands));

    // Only now is it certain that no other polydropd is receiving into it.
    remove_leftovers(&download_dir);

    info!("Ready, hidden, on port {port}");
    Service::new(state, config_file, history, quick_share, signals)
        .run(receiver, events, async {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
                // Logging out ends the bus. No app can reach this process after that,
                // and it would keep Bluetooth and the port from the next one.
                () = connection.closed() => warn!("The session D-Bus is gone"),
            }
        })
        .await;
    info!("Stopped");
    // Threads of the engine can outlive it.
    std::process::exit(0);
}

/// Deletes incomplete files that a crash or a power loss left behind.
fn remove_leftovers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(PartFile::PREFIX)
            && name.ends_with(PartFile::SUFFIX)
            && let Err(e) = std::fs::remove_file(entry.path())
        {
            warn!("Cannot delete an incomplete file: {e}");
        }
    }
}

/// Reports programs that leave the bus, so a crashed client cannot keep a search
/// running.
async fn watch_clients(connection: zbus::Connection, commands: mpsc::Sender<Command>) {
    let changes = async {
        zbus::fdo::DBusProxy::new(&connection)
            .await?
            .receive_name_owner_changed()
            .await
    };
    let mut changes = match changes.await {
        Ok(changes) => changes,
        Err(e) => {
            warn!("Cannot watch for clients that leave: {e}");
            return;
        }
    };
    while let Some(change) = changes.next().await {
        let Ok(change) = change.args() else { continue };
        if change.new_owner().is_none() {
            let gone = Command::ClientGone(change.name().to_string());
            if commands.send(gone).await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_incomplete_files_are_removed() {
        let dir = std::env::temp_dir().join(format!("polydrop-leftovers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [".quickshare-0123.part", "movie.part", ".quickshare-notes"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        remove_leftovers(&dir);
        assert!(!dir.join(".quickshare-0123.part").exists());
        assert!(dir.join("movie.part").exists());
        assert!(dir.join(".quickshare-notes").exists());
    }
}
