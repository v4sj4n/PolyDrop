//! Omdrop resolves the radio's peer table. Only advertise a target after
//! its AirDrop service answers a Discover request over the AWDL interface.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv6Addr, SocketAddrV6};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Result, ensure};
use futures_util::stream::FuturesUnordered;
use futures_util::{FutureExt, StreamExt, stream};
use owly_airdrop::driver::sender::{Event, Payload, Sender};
use owly_airdrop::proto::mdns::{
    MAX_MESSAGE, MDNS_PORT, Message, Name, Question, RData, SUPPORTS_MIXED_TYPES, rtype,
};
use owly_airdrop::proto::sender::{Config, Outcome};
use polydrop_dbus::{AIRDROP, Device, TransferState};
use tokio::net::UdpSocket;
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
    // Phones change their address now and then. The old one is the device that
    // did not answer while another of its name did.
    let answered: HashSet<String> = listed
        .values()
        .filter(|(_, misses)| *misses == 0)
        .map(|(device, _)| device.name.clone())
        .collect();
    listed.retain(|_, (device, misses)| {
        *misses == 0 || (*misses <= MISSES && !answered.contains(&device.name))
    });
    listed.values().map(|(device, _)| device.clone()).collect()
}

/// How long the person at the other device has to accept. Apple devices stop
/// asking sooner by themselves.
const ASK_TIMEOUT: Duration = Duration::from_secs(60);

pub fn sender(name: String) -> Result<Sender> {
    // Omdrop uses the interface MAC without separators as the DNS-SD service ID.
    let mac = std::fs::read_to_string("/sys/class/net/awdl0/address")?;
    let mut config = Config::new(name, mac.trim().replace(':', ""));
    config.ask_timeout = ASK_TIMEOUT;
    Ok(Sender::new(config)?)
}

/// The port of Apple devices.
const AIRDROP_PORT: u16 = 8770;

/// Flags of a peer that reads gzip archives, for one that did not tell.
const GZIP_ONLY: u32 = SUPPORTS_MIXED_TYPES;

/// What a peer announces about its AirDrop service.
#[derive(Debug, PartialEq)]
struct Announced {
    port: u16,
    /// What it can receive, or 0 when it does not tell.
    flags: u32,
}

fn announced(answer: &[u8]) -> Option<Announced> {
    let answer = Message::decode(answer).ok()?;
    let mut found = Announced { port: 0, flags: 0 };
    for record in answer.answers.iter().chain(&answer.additional) {
        if record.name.instance_label().is_none() {
            continue;
        }
        match &record.data {
            RData::Srv { port, .. } => found.port = *port,
            RData::Txt(entries) => {
                found.flags = entries
                    .iter()
                    .filter_map(|entry| std::str::from_utf8(entry).ok())
                    .find_map(|entry| entry.strip_prefix("flags=")?.parse().ok())
                    .unwrap_or(0);
            }
            _ => {}
        }
    }
    (found.port != 0).then_some(found)
}

/// Asks a peer directly which port its AirDrop service uses, because Android
/// picks a random one. In tests, a question to the whole group got no answer.
async fn ask_service(peer: SocketAddrV6) -> Option<Announced> {
    let question = Message {
        questions: vec![Question {
            name: Name::service(),
            qtype: rtype::PTR,
            unicast: true,
        }],
        ..Message::default()
    }
    .encode();
    let socket = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).await.ok()?;
    // Connected, so that no other device can answer.
    let to = SocketAddrV6::new(*peer.ip(), MDNS_PORT, 0, peer.scope_id());
    socket.connect(to).await.ok()?;
    let mut answer = vec![0; MAX_MESSAGE];
    // The radios are not always on the same channel, so one question can get lost.
    for _ in 0..4 {
        let _ = socket.send(&question).await;
        if let Ok(Ok(length)) = timeout(Duration::from_secs(1), socket.recv(&mut answer)).await
            && let Some(service) = announced(&answer[..length])
        {
            return Some(service);
        }
    }
    None
}

/// The device behind `addr`, or why it cannot be listed.
async fn discover(sender: &Sender, addr: SocketAddrV6) -> Result<Device, String> {
    let port = addr.port();
    let peer = match timeout(Duration::from_secs(4), sender.discover(addr)).await {
        Ok(Ok(Some(peer))) => peer,
        Ok(Ok(None)) => {
            return Err(format!(
                "port {port} answered but does not want to be listed"
            ));
        }
        Ok(Err(e)) => return Err(format!("port {port} did not connect: {e}")),
        Err(_) => return Err(format!("port {port} did not answer in 4 seconds")),
    };
    let kind = match peer.model_name.as_deref() {
        Some(model) if model.starts_with("iPhone") => "phone",
        Some(model) if model.starts_with("iPad") => "tablet",
        Some(model) if model.contains("Mac") => "laptop",
        _ => "unknown",
    };
    debug!("AirDrop peer {addr} answered, model {:?}", peer.model_name);
    Ok(Device {
        id: format!("airdrop:{addr}"),
        name: super::display_name(&peer.computer_name),
        kind: kind.into(),
        protocol: AIRDROP.into(),
        problem: None,
    })
}

/// Tries the usual port, which Apple devices use, and the one the peer
/// announces at the same time, and takes the first that answers.
async fn reach(sender: &Sender, usual: SocketAddrV6) -> Result<Device, String> {
    let announced = async {
        match ask_service(usual).await {
            Some(Announced { port, .. }) if port != usual.port() => {
                let mut addr = usual;
                addr.set_port(port);
                discover(sender, addr).await
            }
            Some(_) => Err("it announced no other port".into()),
            None => Err("it announced no port".into()),
        }
    };
    let mut tries =
        FuturesUnordered::from_iter([discover(sender, usual).boxed(), announced.boxed()]);
    let mut reasons = Vec::new();
    while let Some(result) = tries.next().await {
        match result {
            Ok(device) => return Ok(device),
            Err(reason) => reasons.push(reason),
        }
    }
    reasons.sort();
    Err(reasons.join("; "))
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
                async move { reach(sender, addr).await.map_err(|reason| (addr, reason)) }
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
    let transfer = async {
        // Apple devices take any archive. The others tell which kinds they can
        // read, and Android cannot read Apple's own.
        let flags = if addr.port() == AIRDROP_PORT {
            0
        } else {
            ask_service(addr)
                .await
                .map(|service| service.flags)
                .filter(|flags| *flags != 0)
                .unwrap_or(GZIP_ONLY)
        };
        sender.send(addr, &payload, flags, Some(tx)).await
    };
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
    fn a_device_with_a_new_address_replaces_its_old_entry() {
        let at = |id: &str, name: &str| Device {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        let mut listed = HashMap::new();
        keep_recent(&mut listed, vec![at("old", "Galaxy"), at("mac", "Mac")]);
        let mut now = keep_recent(&mut listed, vec![at("new", "Galaxy")]);
        now.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(now, [at("mac", "Mac"), at("new", "Galaxy")]);
        // Two devices that both answer are two devices.
        let both = vec![at("new", "Galaxy"), at("other", "Galaxy")];
        assert_eq!(keep_recent(&mut listed, both).len(), 3);
    }

    /// What a Galaxy S25 Ultra answered.
    #[test]
    fn an_android_phone_announces_its_own_port() {
        let answer: Vec<u8> = "000084000000000100000005085f61697264726f70045f746370056c6f63616c\
            00000c000100001194000f0c326331613530393962323137c00c10416e64726f69645f4841475052484d\
            4dc01a001c8001000000780010fe8000000000000044aa44fffe209b04c03a002f8001000000780008c0\
            3a000400000008c02b0010800100001194000a09666c6167733d343839c02b0021800100000078000800\
            0000008e4bc03ac02b002f8001000000780009c02b00050000800040"
            .as_bytes()
            .chunks(2)
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        assert_eq!(
            announced(&answer),
            Some(Announced {
                port: 36427,
                flags: 489
            })
        );
        for length in 0..answer.len() {
            // A cut answer must not crash the service.
            let _ = announced(&answer[..length]);
        }
        assert_eq!(announced(b""), None);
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
