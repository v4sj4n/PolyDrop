//! One explicitly requested, time-limited AirDrop window on Aurora.
//! Starting AWDL can take minutes. Never block the D-Bus command loop on it.

mod archive;
mod peer;
mod radio;
mod receive;
mod upload;

use std::collections::{HashMap, HashSet};
use std::net::SocketAddrV6;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use owly_airdrop::driver::tls;
use polydrop_dbus::{Device, Error, Transfer, TransferState};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{interval, timeout};
use tokio_rustls::TlsAcceptor;

use crate::service::Shared;
use crate::state::Request;

pub use radio::{capability, previous_failure, tidy, turns_off};

pub enum Decision {
    Accept,
    Decline,
    Cancel,
}

pub enum Update {
    Ready(u32, u32),
    Devices(Vec<Device>),
    SearchFailed,
    Request(Request, mpsc::UnboundedSender<Decision>),
    Started(String),
    Progress(String, u64),
    Ended(String, TransferState, Vec<String>),
    Stopped(String),
}

fn display_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(128).collect();
    if name.trim().is_empty() {
        "Unknown device".into()
    } else {
        name.trim().into()
    }
}

#[derive(Default)]
pub struct AirDrop {
    pub clients: HashSet<String>,
    pub incoming: HashMap<String, mpsc::UnboundedSender<Decision>>,
    outgoing: HashMap<String, JoinHandle<()>>,
    search: Option<JoinHandle<()>>,
    wake: Option<JoinHandle<()>>,
    index: Option<u32>,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
    events: Option<mpsc::Receiver<Update>>,
    tx: Option<mpsc::Sender<Update>>,
}

impl AirDrop {
    pub fn running(&self) -> bool {
        self.task.is_some()
    }

    pub fn start(&mut self, shared: Shared, seconds: u32) {
        let (tx, rx) = mpsc::channel(64);
        let (stop, mut stopped) = oneshot::channel();
        self.events = Some(rx);
        self.tx = Some(tx.clone());
        self.stop = Some(stop);
        self.task = Some(tokio::spawn(async move {
            let result = window(shared, seconds, &tx, &mut stopped).await;
            let reason = result.err().map(|e| format!("{e:#}")).unwrap_or_default();
            let _ = tx.send(Update::Stopped(reason)).await;
        }));
    }

    pub async fn next(&mut self) -> Update {
        match &mut self.events {
            Some(rx) => rx
                .recv()
                .await
                .unwrap_or_else(|| Update::Stopped("AirDrop stopped.".into())),
            None => std::future::pending().await,
        }
    }

    pub fn ready(&mut self, index: u32) {
        self.index = Some(index);
        self.refresh_search();
        self.wake();
    }

    /// Makes devices nearby answer for the next two minutes, if anyone searches.
    pub fn wake(&mut self) {
        self.rest();
        if self.search.is_some() {
            self.wake = Some(tokio::spawn(peer::wake()));
        }
    }

    /// Lets phones nearby return to their Wi-Fi.
    pub fn rest(&mut self) {
        if let Some(task) = self.wake.take() {
            task.abort();
        }
    }

    pub fn refresh_search(&mut self) {
        if self.clients.is_empty() {
            self.rest();
            if let Some(task) = self.search.take() {
                task.abort();
                tracing::debug!("AirDrop search stopped");
            }
        } else if self.search.is_none()
            && let (Some(index), Some(tx)) = (self.index, self.tx.clone())
        {
            tracing::debug!("AirDrop search started");
            self.search = Some(tokio::spawn(async move {
                if let Err(e) = peer::search(index, tx.clone()).await {
                    tracing::warn!("AirDrop discovery stopped: {e}");
                    let _ = tx.send(Update::SearchFailed).await;
                }
            }));
        }
    }

    pub fn send(
        &mut self,
        transfer: &Transfer,
        device: &str,
        name: String,
        paths: Vec<String>,
    ) -> Result<(), Error> {
        let addr = device
            .strip_prefix("airdrop:")
            .and_then(|s| s.parse::<SocketAddrV6>().ok())
            .filter(|addr| addr.ip().is_unicast_link_local() && Some(addr.scope_id()) == self.index)
            .ok_or_else(|| Error::NotFound("That AirDrop device is gone.".into()))?;
        let config = peer::config(name).map_err(|e| Error::Unavailable(e.to_string()))?;
        let tx = self
            .tx
            .clone()
            .ok_or_else(|| Error::Unavailable("AirDrop is hidden.".into()))?;
        let id = transfer.id.clone();
        self.outgoing.insert(
            id.clone(),
            tokio::spawn(peer::send(config, addr, paths, transfer.size, id, tx)),
        );
        Ok(())
    }

    pub fn forget(&mut self, id: &str, engine_id: &str) {
        self.incoming.remove(engine_id);
        if let Some(task) = self.outgoing.remove(id) {
            task.abort();
        }
    }

    pub fn stop(&mut self) {
        self.clients.clear();
        self.refresh_search();
        self.index = None;
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        for (_, task) in self.outgoing.drain() {
            task.abort();
        }
        self.incoming.clear();
    }

    pub fn stopped(&mut self) {
        self.stop();
        *self = Self::default();
    }

    pub async fn shutdown(&mut self) {
        self.stop();
        self.events.take();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

async fn window(
    shared: Shared,
    seconds: u32,
    tx: &mpsc::Sender<Update>,
    stopped: &mut oneshot::Receiver<()>,
) -> Result<()> {
    // A Quick Share send may still be on its way back from a phone's hotspot.
    tokio::select! {
        biased;
        _ = &mut *stopped => return Ok(()),
        () = rqs_lib::own_network() => {}
    }
    ensure!(
        !radio::visible().await?,
        "Another app is already using AirDrop. Stop its session first."
    );
    if stopped.try_recv().is_ok() {
        return Ok(());
    }
    // Each try disturbs Wi-Fi for minutes.
    if let Some(reason) = radio::previous_failure() {
        bail!(reason);
    }
    let started = tokio::select! {
        biased;
        _ = &mut *stopped => None,
        reason = radio::failure() => {
            if let Err(e) = radio::stop().await {
                tracing::warn!("{e:#}");
            }
            bail!(reason);
        }
        result = timeout(Duration::from_secs(240), radio::start(seconds)) => Some(result),
    };
    let result = match started {
        Some(Ok(Ok(()))) => tokio::select! {
            _ = stopped => Ok(()),
            result = serve(shared, seconds, tx) => result,
        },
        Some(Ok(Err(e))) => return Err(e),
        Some(Err(_)) => Err(anyhow::anyhow!("AirDrop took too long to start.")),
        None => Ok(()),
    };
    radio::stop()
        .await
        .context("Check whether AirDrop is still visible")?;
    result
}

fn acceptor() -> Result<TlsAcceptor> {
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    Ok(TlsAcceptor::from(tls::server_config(
        &tls::Identity::generate()?,
    )?))
}

async fn serve(shared: Shared, seconds: u32, tx: &mpsc::Sender<Update>) -> Result<()> {
    let addr = radio::address()?;
    let listener = TcpListener::bind(addr)
        .await
        .context("Cannot listen on awdl0 port 8771")?;
    let tls = acceptor()?;
    tracing::debug!("AirDrop radio is up, listening on {addr}");
    tx.send(Update::Ready(addr.scope_id(), seconds)).await?;
    let mut connections = JoinSet::new();
    let mut count = 0u64;
    let mut check = interval(Duration::from_secs(5));
    let deadline = tokio::time::sleep(Duration::from_secs(seconds.into()));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => return Ok(()),
            result = listener.accept(), if connections.len() < 16 => {
                let (stream, from) = result?;
                count += 1;
                tracing::debug!("AirDrop connection {count} from {from}");
                connections.spawn(receive::connection(stream, tls.clone(), shared.clone(), format!("airdrop:in:{count}"), tx.clone()));
            }
            Some(_) = connections.join_next() => {}
            _ = check.tick() => {
                if !radio::visible().await? || radio::address()? != addr {
                    bail!("The AirDrop radio went offline.");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::Config, state::State};
    use owly_airdrop::{driver::sender::Sender, proto::sender};
    use std::fs;

    // Real IPv6, TLS, /Discover, /Ask and /Upload without touching the radio.
    #[tokio::test]
    async fn discover_rename_decline_and_receive_without_overwriting() {
        timeout(Duration::from_secs(10), exchange()).await.unwrap();
    }

    async fn exchange() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("received");
        let source = dir.path().join("photo.jpg");
        let bytes = vec![0x39; 200_000];
        fs::write(&source, &bytes).unwrap();
        let shared = Shared::new(State::new(
            Config {
                download_dir: Some(dest.clone()),
                ..Default::default()
            },
            "Desk".into(),
        ));
        let tls = acceptor().unwrap();
        let listener = TcpListener::bind("[::1]:0").await.unwrap();
        let std::net::SocketAddr::V6(addr) = listener.local_addr().unwrap() else {
            unreachable!()
        };
        let (tx, mut rx) = mpsc::channel(64);
        let mut tasks = JoinSet::new();
        tasks.spawn({
            let shared = shared.clone();
            let tx = tx.clone();
            async move {
                for n in 0..4 {
                    let (socket, _) = listener.accept().await.unwrap();
                    receive::connection(
                        socket,
                        tls.clone(),
                        shared.clone(),
                        format!("airdrop:in:{n}"),
                        tx.clone(),
                    )
                    .await;
                }
            }
        });
        let config = || sender::Config::new("Phone", "012345abcdef");
        for name in ["Desk", "New name"] {
            shared.lock().device_name = name.into();
            let peer = Sender::new(config())
                .unwrap()
                .discover(addr)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(peer.computer_name, name);
        }
        for accept in [false, true] {
            let send_id = format!("send-{accept}");
            tasks.spawn(peer::send(
                config(),
                addr,
                vec![source.to_string_lossy().into_owned()],
                bytes.len() as u64,
                send_id.clone(),
                tx.clone(),
            ));
            let mut received = false;
            loop {
                match rx.recv().await.unwrap() {
                    Update::Request(request, reply) => {
                        assert_eq!(request.files, ["photo.jpg"]);
                        assert_eq!(request.device, "Phone");
                        assert_eq!(request.size, bytes.len() as u64);
                        assert!(!dest.exists());
                        if accept {
                            fs::create_dir(&dest).unwrap();
                            fs::write(dest.join("photo.jpg"), "original").unwrap();
                            reply.send(Decision::Accept).unwrap();
                        } else {
                            reply.send(Decision::Decline).unwrap();
                        }
                    }
                    Update::Ended(id, state, paths) if id == send_id => {
                        assert_eq!(
                            state,
                            if accept {
                                TransferState::Completed
                            } else {
                                TransferState::Declined
                            }
                        );
                        assert_eq!(received, accept);
                        assert!(paths.is_empty());
                        break;
                    }
                    Update::Ended(_, state, paths) => {
                        assert_eq!(state, TransferState::Completed);
                        assert_eq!(fs::read(&paths[0]).unwrap(), bytes);
                        assert_eq!(fs::read(dest.join("photo.jpg")).unwrap(), b"original");
                        received = true;
                    }
                    Update::Started(_) | Update::Progress(_, _) => assert!(accept),
                    _ => panic!("unexpected radio event"),
                }
            }
        }
        while let Some(task) = tasks.join_next().await {
            task.unwrap();
        }
    }

    /// How long the other device waits for its prompt, and for the file, when
    /// the radio is not the limit. Prints, because it depends on the machine:
    /// `cargo test --release -p polydropd loopback_speed -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "a measurement, and only meaningful in a release build"]
    async fn loopback_speed() {
        const SIZE: usize = 1 << 30;
        let dir = tempfile::tempdir().unwrap();
        let mut random = 1u64;
        let video: Vec<u8> = (0..1 << 17)
            .flat_map(|_| {
                random ^= random << 13;
                random ^= random >> 7;
                random ^= random << 17;
                random.to_le_bytes()
            })
            .collect();
        let line = b"The quick brown fox jumps over the lazy dog 0123456789.\n";
        let text: Vec<u8> = (0..1usize << 20)
            .map(|i| line[(i + i / 977) % line.len()])
            .collect();
        for (name, block) in [("video.mp4", video), ("log.txt", text)] {
            let source = dir.path().join(name);
            fs::write(&source, block.repeat(SIZE >> 20)).unwrap();
            for flags in ["dvzip", "gzip"] {
                let dest = dir.path().join("received");
                let shared = Shared::new(State::new(
                    Config {
                        download_dir: Some(dest.clone()),
                        ..Default::default()
                    },
                    "Desk".into(),
                ));
                let tls = acceptor().unwrap();
                let listener = TcpListener::bind("[::1]:0").await.unwrap();
                let std::net::SocketAddr::V6(addr) = listener.local_addr().unwrap() else {
                    unreachable!()
                };
                let (tx, mut rx) = mpsc::channel(64);
                tokio::spawn({
                    let tx = tx.clone();
                    async move {
                        let (socket, _) = listener.accept().await.unwrap();
                        receive::connection(socket, tls, shared, "in".into(), tx).await;
                    }
                });
                let start = std::time::Instant::now();
                tokio::spawn(peer::upload(
                    sender::Config::new("Phone", "012345abcdef"),
                    addr,
                    vec![source.to_string_lossy().into_owned()],
                    SIZE as u64,
                    "out".into(),
                    tx,
                    std::future::ready(if flags == "gzip" { peer::GZIP_ONLY } else { 0 }),
                ));
                let mut asked = Duration::ZERO;
                let mut ends = 0;
                while ends < 2 {
                    match rx.recv().await.unwrap() {
                        Update::Request(_, reply) => {
                            asked = start.elapsed();
                            reply.send(Decision::Accept).unwrap();
                        }
                        Update::Ended(_, state, _) => {
                            assert_eq!(state, TransferState::Completed);
                            ends += 1;
                        }
                        _ => {}
                    }
                }
                let total = start.elapsed();
                println!("{name} {flags}: prompt after {asked:.2?}, done after {total:.2?}");
                assert_eq!(
                    fs::read(dest.join(name)).unwrap(),
                    fs::read(&source).unwrap()
                );
                fs::remove_dir_all(dest).unwrap();
            }
            fs::remove_file(source).unwrap();
        }
    }
}
