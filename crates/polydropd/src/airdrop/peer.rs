//! Omdrop resolves the radio's peer table. Only advertise a target after
//! its AirDrop service answers a Discover request over the AWDL interface.

use std::collections::HashMap;
use std::net::{Ipv6Addr, SocketAddrV6};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Result, ensure};
use futures_util::{StreamExt, stream};
use owly_airdrop::driver::sender::{Event, Payload, Sender};
use owly_airdrop::proto::sender::{Config, Outcome};
use polydrop_dbus::{AIRDROP, Device, TransferState};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};
use tracing::debug;

use super::{Update, radio};

fn endpoint(row: &str, index: u32) -> Option<SocketAddrV6> {
    let addr = row.split_whitespace().last()?.strip_prefix('[')?;
    let (ip, port) = addr.split_once("%awdl0]:")?;
    let ip = ip.parse::<Ipv6Addr>().ok()?;
    let port = port.parse().ok()?;
    (ip.is_unicast_link_local() && port != 0).then(|| SocketAddrV6::new(ip, port, 0, index))
}

/// How many searches in a row a listed device may miss. AWDL radios take turns,
/// so a device that is still there often misses one.
const MISSES: u8 = 3;

/// Adds devices that answered recently to those that answered now.
fn keep_recent(listed: &mut HashMap<String, (Device, u8)>, found: Vec<Device>) -> Vec<Device> {
    for (_, misses) in listed.values_mut() {
        *misses += 1;
    }
    for device in found {
        listed.insert(device.id.clone(), (device, 0));
    }
    listed.retain(|_, (_, misses)| *misses <= MISSES);
    listed.values().map(|(device, _)| device.clone()).collect()
}

pub fn sender(name: String) -> Result<Sender> {
    // Omdrop uses the interface MAC without separators as the DNS-SD service ID.
    let mac = std::fs::read_to_string("/sys/class/net/awdl0/address")?;
    Ok(Sender::new(Config::new(name, mac.trim().replace(':', "")))?)
}

pub async fn search(index: u32, updates: mpsc::Sender<Update>) -> Result<()> {
    let sender = sender(String::new())?;
    // Wake devices set to Everyone without loading any Apple contact record.
    let _advert = Command::new("/usr/lib/omdrop/ble-airdrop-adv.py")
        .args(["--hashes", "0000000000000000", "--seconds", "600"])
        .kill_on_drop(true)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok();
    // Why each peer in range is not listed. Logged when it changes.
    let mut unlisted: HashMap<SocketAddrV6, String> = HashMap::new();
    let mut listed = HashMap::new();
    loop {
        let output = timeout(
            Duration::from_secs(10),
            Command::new(radio::PEERS)
                .arg("--list")
                .kill_on_drop(true)
                .output(),
        )
        .await??;
        ensure!(
            matches!(output.status.code(), Some(0 | 1)),
            "Cannot read AirDrop peers."
        );
        let rows = String::from_utf8_lossy(&output.stdout);
        let peers: Vec<_> = rows
            .lines()
            .filter_map(|row| endpoint(row, index))
            .take(32)
            .collect();
        let mut results = stream::iter(peers)
            .map(|addr| {
                let sender = &sender;
                async move {
                    let peer = match timeout(Duration::from_secs(4), sender.discover(addr)).await {
                        Ok(Ok(Some(peer))) => peer,
                        Ok(Ok(None)) => {
                            return Err((
                                addr,
                                "it answered but does not want to be listed".into(),
                            ));
                        }
                        Ok(Err(e)) => return Err((addr, format!("it did not connect: {e}"))),
                        Err(_) => return Err((addr, "it did not answer in 4 seconds".to_owned())),
                    };
                    let kind = match peer.model_name.as_deref() {
                        Some(model) if model.starts_with("iPhone") => "phone",
                        Some(model) if model.starts_with("iPad") => "tablet",
                        Some(model) if model.contains("Mac") => "laptop",
                        _ => "unknown",
                    };
                    let name = super::display_name(&peer.computer_name);
                    Ok(Device {
                        id: format!("airdrop:{addr}"),
                        name,
                        kind: kind.into(),
                        protocol: AIRDROP.into(),
                        problem: None,
                    })
                }
            })
            .buffer_unordered(8);
        let mut found = Vec::new();
        let mut missing = HashMap::new();
        while let Some(result) = results.next().await {
            match result {
                Ok(device) => found.push(device),
                Err((addr, reason)) => {
                    if unlisted.get(&addr) != Some(&reason) {
                        debug!("No answer from AirDrop peer {addr}: {reason}");
                    }
                    missing.insert(addr, reason);
                }
            }
        }
        unlisted = missing;
        let devices = keep_recent(&mut listed, found);
        updates.send(Update::Devices(devices)).await?;
        sleep(Duration::from_secs(3)).await;
    }
}

pub async fn send(
    sender: Sender,
    addr: SocketAddrV6,
    paths: Vec<String>,
    size: u64,
    id: String,
    updates: mpsc::Sender<Update>,
) {
    let payload = Payload::Files(paths.into_iter().map(Into::into).collect());
    let (tx, mut rx) = mpsc::unbounded_channel();
    let transfer = sender.send(addr, &payload, 0, Some(tx));
    tokio::pin!(transfer);
    let result = loop {
        tokio::select! {
            biased;
            Some(event) = rx.recv() => {
                let update = match event {
                    Event::Accepted => Update::Started(id.clone()),
                    Event::Progress(p) => {
                        // Wire progress counts compressed bytes.
                        let done = (u128::from(size) * u128::from(p.sent) / u128::from(p.total.max(1))) as u64;
                        Update::Progress(id.clone(), done)
                    }
                };
                if updates.send(update).await.is_err() { return; }
            }
            result = &mut transfer => break result,
        }
    };
    let state = match result {
        Ok(Outcome::Delivered) => TransferState::Completed,
        Ok(Outcome::Declined) => TransferState::Declined,
        Err(e) => {
            debug!("AirDrop transfer {id} to {addr} failed: {e}");
            TransferState::Failed
        }
        _ => TransferState::Failed,
    };
    let _ = updates.send(Update::Ended(id, state, vec![])).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_stays_through_a_few_missed_searches() {
        let mac = Device {
            id: "airdrop:a".into(),
            name: "Mac".into(),
            ..Default::default()
        };
        let mut listed = HashMap::new();
        assert_eq!(keep_recent(&mut listed, vec![mac.clone()]).len(), 1);
        for _ in 0..MISSES {
            assert_eq!(keep_recent(&mut listed, vec![]).len(), 1);
        }
        assert!(keep_recent(&mut listed, vec![]).is_empty());
        // An answer starts the count again.
        keep_recent(&mut listed, vec![mac.clone()]);
        keep_recent(&mut listed, vec![]);
        keep_recent(&mut listed, vec![mac]);
        for _ in 0..MISSES {
            assert_eq!(keep_recent(&mut listed, vec![]).len(), 1);
        }
    }

    #[test]
    fn only_link_local_endpoints_on_awdl_are_targets() {
        let row = "e2:9d:03:6c:58:23  -43 dBm  [fe80::e09d:3ff:fe6c:5823%awdl0]:8770";
        assert_eq!(
            endpoint(row, 6).unwrap().to_string(),
            "[fe80::e09d:3ff:fe6c:5823%6]:8770"
        );
        assert!(endpoint(&row.replace("awdl0", "wld0"), 6).is_none());
        assert!(endpoint("[::1%awdl0]:443", 6).is_none());
        assert!(endpoint("no devices found", 6).is_none());
    }
}
