//! Runs the unmodified Quick Share engine against a real phone and measures it.
//!
//! This exists for the milestone 1 phone test only. It has no window and is not
//! part of PolyDrop.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use rqs_lib::channel::{
    subscribe_progress, ChannelAction, ChannelDirection, ChannelMessage, ProgressGate, TransferType,
};
use rqs_lib::{EndpointInfo, OutboundPayload, SendInfo, State, Visibility, RQS};
use tokio::sync::{broadcast, mpsc};

const USAGE: &str = "\
Usage:
  phone-test receive [options]          Wait for files from a phone
  phone-test send [options] FILE...     Send files to a phone

Options:
  --name NAME     Name shown on the phone (default: this computer's name)
  --port PORT     Fixed port, for a firewall rule (default: any free port)
  --dir DIR       Where received files go (default: ./received)
  --yes           receive: accept without asking
  --qr            send: show a QR code for the phone to scan
  --to NAME       send: send to this device as soon as it is found
  --log FILE      Engine log (default: phone-test.log). It contains file names

Every transfer prints a row for bench/RESULTS.md. Press Ctrl+C to stop.";

struct Options {
    send: bool,
    name: Option<String>,
    port: Option<u32>,
    dir: PathBuf,
    yes: bool,
    qr: bool,
    to: Option<String>,
    log: PathBuf,
    files: Vec<PathBuf>,
}

fn parse_args() -> Result<Options> {
    let mut args = std::env::args().skip(1);
    let send = match args.next().as_deref() {
        Some("send") => true,
        Some("receive") => false,
        Some("-h" | "--help") => {
            println!("{USAGE}");
            std::process::exit(0);
        }
        _ => bail!("{USAGE}"),
    };
    let mut o = Options {
        send,
        name: None,
        port: None,
        dir: "received".into(),
        yes: false,
        qr: false,
        to: None,
        log: "phone-test.log".into(),
        files: Vec::new(),
    };
    while let Some(arg) = args.next() {
        let mut value = || args.next().with_context(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--name" => o.name = Some(value()?),
            "--port" => o.port = Some(value()?.parse().context("--port needs a number")?),
            "--dir" => o.dir = value()?.into(),
            "--to" => o.to = Some(value()?),
            "--log" => o.log = value()?.into(),
            "--yes" => o.yes = true,
            "--qr" => o.qr = true,
            _ if arg.starts_with("--") => bail!("Unknown option {arg}\n\n{USAGE}"),
            _ => o.files.push(arg.into()),
        }
    }
    if o.send && o.files.is_empty() {
        bail!("Name at least one file to send\n\n{USAGE}");
    }
    if !o.send && !o.files.is_empty() {
        bail!("receive takes no files\n\n{USAGE}");
    }
    for file in &mut o.files {
        if !file.is_file() {
            bail!("{} is not a file", file.display());
        }
        *file = file.canonicalize()?;
    }
    Ok(o)
}

/// What is measured for one transfer.
#[derive(Default)]
struct Timing {
    /// Receiving: when the user accepted here. Sending: when the engine reported
    /// that the phone accepted.
    accepted: Option<Instant>,
    /// When the first progress above zero was seen.
    first_byte: Option<Instant>,
    /// Bytes moved so far.
    bytes: u64,
    /// The last tenth that was printed, so progress prints ten lines at most.
    tenth: u64,
}

fn megabytes(bytes: u64) -> f64 {
    bytes as f64 / 1_000_000.0
}

/// Prints the result and a Markdown row for the results file.
fn report(msg: &ChannelMessage, state: &State, timing: &Timing) {
    let now = Instant::now();
    let direction = match msg.rtype {
        Some(TransferType::Inbound) => "phone to computer",
        _ => "computer to phone",
    };
    let result = match state {
        State::Finished => "ok",
        State::Rejected => "declined",
        State::Cancelled => "cancelled",
        _ => "FAILED",
    };
    let seconds = timing
        .accepted
        .map(|start| now.duration_since(start).as_secs_f64());
    let first = match (timing.accepted, timing.first_byte) {
        (Some(start), Some(first)) => {
            format!("{:.2}", first.duration_since(start).as_secs_f64())
        }
        _ => "-".into(),
    };
    let (time, speed) = match seconds {
        Some(s) if s > 0.0 => (
            format!("{s:.1}"),
            format!("{:.1}", megabytes(timing.bytes) / s),
        ),
        _ => ("-".into(), "-".into()),
    };
    println!(
        "\n| {direction} | {result} | {:.1} | {time} | {first} | {speed} |",
        megabytes(timing.bytes)
    );
    println!("  (direction, result, MB, seconds, seconds to first byte, MB/s)\n");
}

fn action(id: &str, action: ChannelAction) -> ChannelMessage {
    ChannelMessage {
        id: id.to_owned(),
        direction: ChannelDirection::FrontToLib,
        action: Some(action),
        ..Default::default()
    }
}

/// Reads lines from the terminal on a thread of its own, because a blocked read
/// cannot be cancelled.
fn read_lines() -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel(8);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.blocking_send(line.trim().to_owned()).is_err() {
                break;
            }
        }
    });
    rx
}

fn print_qr(url: &str) -> Result<()> {
    let image = qrcode::QrCode::new(url)
        .map_err(anyhow::Error::msg)?
        .render::<qrcode::render::unicode::Dense1x2>()
        .build();
    println!("Scan this with the phone's camera:\n\n{image}\n");
    Ok(())
}

async fn send_to(
    sender: &mpsc::Sender<SendInfo>,
    device: &EndpointInfo,
    files: &[PathBuf],
) -> Result<()> {
    let (Some(ip), Some(port)) = (&device.ip, &device.port) else {
        bail!("That device has no address");
    };
    let name = device.name.clone().unwrap_or_default();
    println!("Sending to {name} at {ip}:{port}. Accept it on the phone.");
    sender
        .send(SendInfo {
            id: device.id.clone(),
            name,
            addr: format!("{ip}:{port}"),
            ob: OutboundPayload::Files(
                files
                    .iter()
                    .map(|f| f.to_string_lossy().into_owned())
                    .collect(),
            ),
        })
        .await
        .context("The engine has stopped")
}

#[tokio::main]
async fn main() -> Result<()> {
    let o = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };

    let log = File::create(&o.log).with_context(|| format!("Cannot write {}", o.log.display()))?;
    let filter = std::env::var("RUST_LOG").unwrap_or_else(|_| "rqs_lib=trace,info".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_writer(Mutex::new(log))
        .init();

    if !o.send {
        std::fs::create_dir_all(&o.dir)?;
    }
    let visibility = if o.send {
        Visibility::Invisible
    } else {
        Visibility::Visible
    };
    let mut rqs = RQS::new(visibility, o.port, Some(o.dir.clone()));
    // Off as in the design: this scan can disturb Bluetooth mice and keyboards.
    rqs.set_nearby_alerts(false);
    rqs.set_device_name(o.name.clone());

    let mut messages = rqs.message_sender.subscribe();
    let mut progress = subscribe_progress();
    let mut gate = ProgressGate::default();
    let (send_queue, _alerts) = rqs.run().await?;

    let (found_tx, mut found) = broadcast::channel(32);
    if o.send {
        if o.qr {
            print_qr(&rqs.discovery_with_qr(found_tx.clone())?)?;
        } else {
            rqs.discovery(found_tx.clone())?;
        }
        println!("Looking for phones. Type a number to send, or Ctrl+C to stop.");
    } else {
        println!(
            "Visible as \"{}\". Files go to {}. Ctrl+C to stop.",
            rqs_lib::device_name(),
            o.dir.display()
        );
    }

    let mut lines = read_lines();
    let mut devices: Vec<EndpointInfo> = Vec::new();
    let mut timings: HashMap<String, Timing> = HashMap::new();
    // Requests waiting for a yes or no here, oldest first.
    let mut waiting: Vec<String> = Vec::new();
    // Transfers already reported. The engine can end one twice.
    let mut ended: HashSet<String> = HashSet::new();
    let (mut ok, mut bad) = (0u32, 0u32);
    let mut sent = false;

    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,

            Ok(device) = found.recv() => {
                // A device without a name is one that has gone.
                if device.name.is_none() {
                    if let Some(gone) = devices.iter_mut().find(|d| d.id == device.id) {
                        println!("  gone: {}", gone.name.as_deref().unwrap_or("?"));
                        gone.ip = None;
                    }
                    continue;
                }
                let n = match devices.iter().position(|d| d.id == device.id) {
                    Some(i) => { devices[i] = device.clone(); i + 1 }
                    None => { devices.push(device.clone()); devices.len() }
                };
                let name = device.name.as_deref().unwrap_or("?");
                println!("  {n}. {name} ({})", device.id);
                let wanted = o.to.as_deref() == Some(name) || device.qr_match == Some(true);
                if wanted && !sent {
                    sent = true;
                    ended.remove(&device.id);
                    send_to(&send_queue, &device, &o.files).await?;
                }
            }

            Some(line) = lines.recv() => {
                if o.send {
                    match line.parse::<usize>().ok().and_then(|n| devices.get(n.wrapping_sub(1))) {
                        Some(device) => {
                            sent = true;
                            ended.remove(&device.id);
                            if let Err(e) = send_to(&send_queue, device, &o.files).await {
                                println!("{e}");
                            }
                        }
                        None => println!("Type one of the numbers above."),
                    }
                } else if !waiting.is_empty() {
                    let id = waiting.remove(0);
                    if line.eq_ignore_ascii_case("y") {
                        timings.entry(id.clone()).or_default().accepted = Some(Instant::now());
                        rqs.message_sender.send(action(&id, ChannelAction::AcceptTransfer))?;
                    } else {
                        rqs.message_sender.send(action(&id, ChannelAction::RejectTransfer))?;
                    }
                }
            }

            Ok(()) = progress.changed() => {
                let fresh = gate.fresh(&progress.borrow_and_update());
                for msg in fresh {
                    let Some(meta) = &msg.meta else { continue };
                    let timing = timings.entry(msg.id.clone()).or_default();
                    timing.bytes = meta.ack_bytes;
                    if meta.ack_bytes > 0 {
                        timing.first_byte.get_or_insert_with(Instant::now);
                    }
                    let tenth = (meta.ack_bytes * 10).checked_div(meta.total_bytes).unwrap_or(0);
                    if tenth > timing.tenth {
                        timing.tenth = tenth;
                        print!("{}% ", tenth * 10);
                        std::io::stdout().flush()?;
                    }
                }
            }

            msg = messages.recv() => {
                let msg = match msg {
                    Ok(msg) => msg,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        println!("(missed {n} engine messages)");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if msg.direction != ChannelDirection::LibToFront {
                    continue;
                }
                gate.saw_state(&msg);
                let Some(state) = msg.state.clone() else { continue };
                let meta = msg.meta.clone().unwrap_or_default();

                match state {
                    State::WaitingForUserConsent => {
                        let from = meta.source.map_or("Unknown".into(), |s| s.name);
                        let what = meta.files.map(|f| f.join(", "))
                            .or(meta.text_description)
                            .unwrap_or_default();
                        println!("\n{from} wants to send {what} ({:.1} MB). Code: {}",
                            megabytes(meta.total_bytes),
                            meta.pin_code.as_deref().unwrap_or("none"));
                        // A new request can reuse the ID of an earlier one.
                        timings.remove(&msg.id);
                        ended.remove(&msg.id);
                        if o.yes {
                            timings.entry(msg.id.clone()).or_default().accepted = Some(Instant::now());
                            rqs.message_sender.send(action(&msg.id, ChannelAction::AcceptTransfer))?;
                        } else {
                            println!("Accept? [y/n]");
                            waiting.push(msg.id.clone());
                        }
                    }
                    State::SentIntroduction => {
                        timings.remove(&msg.id);
                        println!("Waiting for the phone. Code: {}",
                            meta.pin_code.as_deref().unwrap_or("none"));
                    }
                    State::SendingFiles => {
                        timings.entry(msg.id.clone()).or_default()
                            .accepted.get_or_insert_with(Instant::now);
                    }
                    State::Finished | State::Rejected | State::Cancelled | State::Disconnected => {
                        waiting.retain(|id| *id != msg.id);
                        let mut timing = timings.remove(&msg.id).unwrap_or_default();
                        if !ended.insert(msg.id.clone()) {
                            continue;
                        }
                        if state == State::Finished {
                            timing.bytes = timing.bytes.max(meta.total_bytes);
                            ok += 1;
                        } else {
                            bad += 1;
                        }
                        report(&msg, &state, &timing);
                        println!("So far: {ok} ok, {bad} not ok");
                        if o.send {
                            println!("Type a number to send again.");
                        }
                    }
                    _ => {
                        ended.remove(&msg.id);
                    }
                }
            }
        }
    }

    println!(
        "\nTotal: {ok} ok, {bad} not ok. Engine log: {}",
        o.log.display()
    );
    // The engine can wait on open connections, and the input thread never ends.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), rqs.stop()).await;
    std::process::exit(0);
}
