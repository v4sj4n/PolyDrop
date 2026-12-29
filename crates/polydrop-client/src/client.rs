//! Keeps a copy of the service's state, and passes the user's actions on.
//!
//! It runs on a thread of its own, so a slow service never freezes the window.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use async_channel::{Receiver, Sender};
use futures_util::{FutureExt, StreamExt, select};
use polydrop_dbus::{
    AIRDROP, Device, PATH, PolyDropProxy, QUICK_SHARE, SERVICE, Transfer, explain,
};
use zbus::proxy::CacheProperties;

const RETRY: Duration = Duration::from_secs(2);

#[derive(Clone, Default)]
pub struct Snapshot {
    pub devices: Vec<Device>,
    pub transfers: Vec<Transfer>,
    /// Seconds since 1970. 0 is hidden.
    pub visible_until: u64,
    pub airdrop_until: u64,
    pub airdrop_status: String,
    pub quick_share_enabled: bool,
    pub allow_unencrypted_hotspot: bool,
    pub airdrop_enabled: bool,
    pub airdrop_problem: Option<String>,
    pub device_name: String,
    pub download_dir: String,
    pub history_enabled: bool,
}

pub enum Update {
    State(Snapshot),
    Progress {
        id: String,
        done: u64,
        speed: u64,
    },
    /// The service cannot be reached.
    Offline(String),
    /// Something the user asked for did not work.
    Refused(String),
}

pub enum Action {
    /// 0 hides.
    ShowFor(u32),
    SetQuickShare(bool),
    SetAllowUnencryptedHotspot(bool),
    SetAirDrop(bool),
    ShowAirDrop(u32),
    Send(String, Vec<PathBuf>),
    Accept(String),
    Reject(String),
    Cancel(String),
    /// An empty name goes back to the computer's own.
    SetDeviceName(String),
    SetDownloadDir(PathBuf),
    SetHistory(bool),
    ClearHistory,
}

pub fn start() -> (Sender<Action>, Receiver<Update>) {
    let (actions, todo) = async_channel::unbounded();
    let (updates, receiver) = async_channel::unbounded();
    std::thread::spawn(move || {
        while !updates.is_closed() {
            let ended = zbus::block_on(session(&todo, &updates));
            if let Err(e) = ended
                && updates
                    .send_blocking(Update::Offline(sentence(&e)))
                    .is_err()
            {
                return;
            }
            std::thread::sleep(RETRY);
            // Clicks made while the service was away would come as a surprise now.
            while todo.try_recv().is_ok() {}
        }
    });
    (actions, receiver)
}

fn sentence(error: &anyhow::Error) -> String {
    match error.downcast_ref::<zbus::Error>() {
        Some(e) => explain(e),
        None => format!("{error:#}"),
    }
}

/// Follows the service until it stops or the window closes.
async fn session(todo: &Receiver<Action>, updates: &Sender<Update>) -> Result<()> {
    let bus = zbus::Connection::session()
        .await
        .context("Cannot reach the session D-Bus")?;
    let polydrop = PolyDropProxy::builder(&bus)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let properties = zbus::fdo::PropertiesProxy::builder(&bus)
        .destination(SERVICE)
        .path(PATH)
        .build()
        .await?;
    let mut changed = properties.receive_properties_changed().await?.fuse();
    let mut progress = polydrop.receive_transfer_progress().await?.fuse();
    let mut owner = polydrop.inner().receive_owner_changed().await?.fuse();

    // Whether AirDrop was running at the last look.
    let mut airdrop = false;
    polydrop.start_discovery(QUICK_SHARE).await?;
    updates
        .send(Update::State(refresh(&polydrop, &mut airdrop).await?))
        .await?;
    loop {
        select! {
            change = changed.next() => {
                change.context("The session D-Bus has stopped")?;
                updates.send(Update::State(refresh(&polydrop, &mut airdrop).await?)).await?;
            }
            signal = progress.next() => {
                let signal = signal.context("The session D-Bus has stopped")?;
                let p = signal.args()?;
                updates
                    .send(Update::Progress { id: p.id().clone(), done: *p.done(), speed: *p.speed() })
                    .await?;
            }
            new = owner.next() => {
                // Nothing here means that the service has left the bus.
                if new.flatten().is_none() {
                    return Err(anyhow!("The PolyDrop service has stopped. Start polydropd."));
                }
                polydrop.start_discovery(QUICK_SHARE).await?;
                updates.send(Update::State(refresh(&polydrop, &mut airdrop).await?)).await?;
            }
            action = todo.recv().fuse() => {
                // The window has closed.
                let Ok(action) = action else { return Ok(()) };
                let refresh_name = matches!(action, Action::SetDeviceName(_));
                if let Err(e) = act(&polydrop, action).await {
                    updates.send(Update::Refused(sentence(&e))).await?;
                } else if refresh_name {
                    updates.send(Update::State(refresh(&polydrop, &mut airdrop).await?)).await?;
                }
            }
        }
    }
}

/// Reads the state, and joins an AirDrop session that something else started,
/// such as the command line or this window before it was reopened.
async fn refresh(polydrop: &PolyDropProxy<'_>, airdrop: &mut bool) -> zbus::Result<Snapshot> {
    let state = read(polydrop).await?;
    let running = state.airdrop_until > 0;
    if running && !*airdrop {
        // It can end at this moment, which the next change shows.
        let _ = polydrop.start_discovery(AIRDROP).await;
    }
    *airdrop = running;
    Ok(state)
}

async fn read(polydrop: &PolyDropProxy<'_>) -> zbus::Result<Snapshot> {
    let visibility = polydrop.visibility().await?;
    let capability = polydrop.capabilities().await?.remove(AIRDROP);
    Ok(Snapshot {
        devices: polydrop.devices().await?,
        transfers: polydrop.transfers().await?,
        visible_until: visibility.get(QUICK_SHARE).copied().unwrap_or(0),
        airdrop_until: visibility.get(AIRDROP).copied().unwrap_or(0),
        airdrop_status: polydrop.airdrop_status().await?,
        quick_share_enabled: polydrop.quick_share_enabled().await?,
        allow_unencrypted_hotspot: polydrop.allow_unencrypted_hotspot().await?,
        airdrop_enabled: polydrop.airdrop_enabled().await?,
        airdrop_problem: capability.and_then(|c| c.reason),
        device_name: polydrop.device_name().await?,
        download_dir: polydrop.download_dir().await?,
        history_enabled: polydrop.history_enabled().await?,
    })
}

/// D-Bus carries text only, and a Linux path can be something else.
fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .with_context(|| format!("{} has a name that cannot be used", path.display()))
}

async fn act(polydrop: &PolyDropProxy<'_>, action: Action) -> Result<()> {
    match action {
        Action::SetQuickShare(on) => polydrop.set_quick_share_enabled(on).await?,
        Action::SetAllowUnencryptedHotspot(on) => {
            polydrop.set_allow_unencrypted_hotspot(on).await?
        }
        Action::SetAirDrop(on) => polydrop.set_airdrop_enabled(on).await?,
        Action::ShowAirDrop(seconds) => {
            polydrop.set_visibility(AIRDROP, seconds).await?;
            if seconds != 0 {
                polydrop.start_discovery(AIRDROP).await?;
            }
        }
        Action::ShowFor(seconds) => polydrop.set_visibility(QUICK_SHARE, seconds).await?,
        Action::Accept(id) => polydrop.accept_transfer(&id).await?,
        Action::Reject(id) => polydrop.reject_transfer(&id).await?,
        Action::Cancel(id) => polydrop.cancel_transfer(&id).await?,
        Action::SetDeviceName(name) => polydrop.set_device_name(&name).await?,
        Action::SetDownloadDir(path) => polydrop.set_download_dir(text(&path)?).await?,
        Action::SetHistory(on) => polydrop.set_history_enabled(on).await?,
        Action::ClearHistory => polydrop.clear_history().await?,
        Action::Send(device, paths) => {
            let paths = paths.iter().map(|p| text(p)).collect::<Result<Vec<_>>>()?;
            polydrop.send_files(&device, &paths).await?;
        }
    }
    Ok(())
}
