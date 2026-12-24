//! The `polydrop` command, a thin client of `polydropd`.

use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use futures_util::StreamExt;
use polydrop_dbus::{Device, PolyDropProxy, QUICK_SHARE, Transfer, TransferState, explain};

/// How long to look for phones.
const SEARCH: Duration = Duration::from_secs(15);

/// Exchange files with nearby phones.
#[derive(Parser)]
#[command(name = "polydrop", version)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Look for nearby devices for 15 seconds
    Devices,
    /// Send files and wait for the result
    Send {
        /// The name or ID of the device
        device: String,
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Let nearby devices find this computer, for example for 10m
    Visible {
        #[arg(default_value = "10m", value_parser = parse_duration)]
        time: u32,
    },
    /// Stop being visible
    Hide,
    /// Show visibility and transfers
    Status,
    /// Print requests and results as they happen
    Watch,
    /// Accept an incoming transfer
    Accept { id: String },
    /// Decline an incoming transfer
    Reject { id: String },
    /// Stop a transfer
    Cancel { id: String },
}

/// "90", "90s", "10m" or "1h", in seconds.
fn parse_duration(text: &str) -> Result<u32, String> {
    let (number, unit) = match text.char_indices().last() {
        Some((at, 's')) => (&text[..at], 1),
        Some((at, 'm')) => (&text[..at], 60),
        Some((at, 'h')) => (&text[..at], 3600),
        _ => (text, 1),
    };
    number
        .parse::<u32>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .filter(|&n| n > 0 && n < u32::MAX)
        .ok_or_else(|| "use a time such as 90s, 10m or 1h".into())
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1e6)
}

fn describe(t: &Transfer) -> String {
    let way = if t.is_incoming() { "from" } else { "to" };
    let mut line = format!(
        "{}  {} {way} {}, {}, {}",
        t.id,
        t.title(),
        t.device,
        megabytes(t.size),
        t.state
    );
    if let Some(code) = &t.code {
        line += &format!(", code {code}");
    }
    if let Some(hint) = &t.hint {
        line += &format!(". {hint}");
    }
    line
}

#[tokio::main]
async fn main() {
    if let Err(e) = run(Cli::parse().command).await {
        let message = match e.downcast_ref::<zbus::Error>() {
            Some(e) => explain(e),
            None => format!("{e:#}"),
        };
        eprintln!("{message}");
        std::process::exit(1);
    }
}

async fn run(command: Cmd) -> Result<()> {
    let bus = zbus::Connection::session()
        .await
        .context("Cannot reach the session D-Bus")?;
    let polydrop = PolyDropProxy::new(&bus).await?;

    match command {
        Cmd::Devices => devices(&polydrop).await?,
        Cmd::Send { device, files } => send(&polydrop, &device, files).await?,
        Cmd::Visible { time } => {
            polydrop.set_visibility(QUICK_SHARE, time).await?;
            println!("Visible as \"{}\".", polydrop.device_name().await?);
        }
        Cmd::Hide => polydrop.set_visibility(QUICK_SHARE, 0).await?,
        Cmd::Status => status(&polydrop).await?,
        Cmd::Watch => watch(&polydrop).await?,
        Cmd::Accept { id } => polydrop.accept_transfer(&id).await?,
        Cmd::Reject { id } => polydrop.reject_transfer(&id).await?,
        Cmd::Cancel { id } => polydrop.cancel_transfer(&id).await?,
    }
    Ok(())
}

async fn devices(polydrop: &PolyDropProxy<'_>) -> Result<()> {
    let mut changes = polydrop.receive_devices_changed().await;
    polydrop.start_discovery(QUICK_SHARE).await?;
    println!("Looking for phones. Open Quick Share on the phone and let everyone find it.");
    let mut shown: Vec<String> = Vec::new();
    let _ = tokio::time::timeout(SEARCH, async {
        while let Some(change) = changes.next().await {
            for device in change.get().await.unwrap_or_default() {
                if !shown.contains(&device.id) {
                    println!("{}  {}", device.name, device.id);
                    shown.push(device.id);
                }
            }
        }
    })
    .await;
    if shown.is_empty() {
        bail!("No devices found. Both devices must be on the same Wi-Fi network.");
    }
    Ok(())
}

/// The device with this ID or name, or nothing while it is not there yet.
fn pick(devices: Vec<Device>, wanted: &str) -> Result<Option<Device>> {
    let mut matches = devices
        .into_iter()
        .filter(|d| d.id == wanted || d.name.eq_ignore_ascii_case(wanted));
    let first = matches.next();
    if let (Some(first), Some(second)) = (&first, matches.next()) {
        bail!(
            "Two devices are called {}. Use an ID instead: {} or {}",
            first.name,
            first.id,
            second.id
        );
    }
    Ok(first)
}

async fn send(polydrop: &PolyDropProxy<'_>, wanted: &str, files: Vec<PathBuf>) -> Result<()> {
    let paths = files
        .iter()
        .map(|f| {
            let full = std::path::absolute(f)?;
            full.to_str()
                .map(str::to_owned)
                .ok_or_else(|| anyhow!("{} has a name that cannot be sent", f.display()))
        })
        .collect::<Result<Vec<_>>>()?;
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();

    let mut changes = polydrop.receive_devices_changed().await;
    let mut transfers = polydrop.receive_transfers_changed().await;
    polydrop.start_discovery(QUICK_SHARE).await?;
    let device = tokio::time::timeout(SEARCH, async {
        while let Some(change) = changes.next().await {
            if let Some(device) = pick(change.get().await?, wanted)? {
                return Ok(device);
            }
        }
        bail!("The PolyDrop service has stopped")
    })
    .await
    .map_err(|_| {
        anyhow!("{wanted} was not found. Run \"polydrop devices\" to see who is near.")
    })??;

    let id = polydrop.send_files(&device.id, &paths).await?;
    println!("Accept the transfer on {}.", device.name);
    let mut code_shown = false;
    while let Some(change) = transfers.next().await {
        let list = change.get().await?;
        let Some(t) = list.iter().find(|t| t.id == id) else {
            continue;
        };
        if let (Some(code), false) = (&t.code, code_shown) {
            println!("Check that it shows the code {code}.");
            code_shown = true;
        }
        match t.state() {
            TransferState::Completed => {
                println!("Sent.");
                return Ok(());
            }
            state if state.is_over() => {
                bail!(
                    t.hint
                        .clone()
                        .unwrap_or_else(|| format!("Not sent: {}.", t.state))
                )
            }
            _ => {}
        }
    }
    bail!("The PolyDrop service has stopped")
}

async fn status(polydrop: &PolyDropProxy<'_>) -> Result<()> {
    let name = polydrop.device_name().await?;
    let visibility = polydrop.visibility().await?;
    match visibility.get(QUICK_SHARE).copied().unwrap_or(0) {
        0 => println!("Hidden. This computer is called \"{name}\"."),
        until => println!(
            "Visible as \"{name}\" for {} more seconds.",
            until.saturating_sub(now())
        ),
    }
    for transfer in polydrop.transfers().await? {
        println!("{}", describe(&transfer));
    }
    Ok(())
}

async fn watch(polydrop: &PolyDropProxy<'_>) -> Result<()> {
    let mut requested = polydrop.receive_transfer_requested().await?;
    let mut finished = polydrop.receive_transfer_finished().await?;
    println!("Waiting for transfers. Press Ctrl+C to stop.");
    loop {
        tokio::select! {
            Some(signal) = requested.next() => {
                let request = signal.args()?;
                println!("{}", describe(request.transfer()));
                println!("  polydrop accept {0}   or   polydrop reject {0}", request.id());
            }
            Some(signal) = finished.next() => {
                let result = signal.args()?;
                println!("{}  {} {}", result.id(), result.state(), result.message());
                for path in result.paths() {
                    println!("  {path}");
                }
            }
            else => bail!("The PolyDrop service has stopped"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("90"), Ok(90));
        assert_eq!(parse_duration("90s"), Ok(90));
        assert_eq!(parse_duration("10m"), Ok(600));
        assert_eq!(parse_duration("1h"), Ok(3600));
        for bad in ["", "m", "0", "-5m", "10d", "99999999h", "1é"] {
            assert!(parse_duration(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn two_devices_with_one_name_need_an_id() {
        let device = |id: &str| Device {
            id: id.into(),
            name: "Galaxy".into(),
            kind: "phone".into(),
            protocol: QUICK_SHARE.into(),
        };
        let both = || vec![device("a"), device("b")];
        assert!(pick(both(), "galaxy").is_err());
        assert_eq!(pick(both(), "b").unwrap().unwrap().id, "b");
        assert!(pick(both(), "Pixel").unwrap().is_none());
    }
}
