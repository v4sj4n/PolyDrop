//! The D-Bus side of the service. It passes every request on and decides nothing.

use std::collections::HashMap;

use polydrop_dbus::{AIRDROP, Capability, Device, Error, HistoryEntry, QUICK_SHARE, Transfer};
use tokio::sync::{mpsc, oneshot};
use tracing::warn;
use zbus::fdo;
use zbus::message::Header;
use zbus::object_server::{InterfaceRef, SignalEmitter};

use crate::service::{Command, Reply, Shared};

pub struct Bus {
    state: Shared,
    commands: mpsc::Sender<Command>,
}

impl Bus {
    pub fn new(state: Shared, commands: mpsc::Sender<Command>) -> Self {
        Self { state, commands }
    }

    async fn ask<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, Error> {
        let stopped = || Error::Unavailable("The service is stopping.".into());
        let (reply, answer) = oneshot::channel();
        self.commands
            .send(command(reply))
            .await
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }

    async fn set<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> fdo::Result<T> {
        self.ask(command).await.map_err(|e| match e {
            Error::ZBus(e) => fdo::Error::Failed(e.to_string()),
            Error::NotFound(m)
            | Error::Unavailable(m)
            | Error::NotSupported(m)
            | Error::InvalidFile(m)
            | Error::Busy(m) => fdo::Error::Failed(m),
        })
    }
}

fn sender(header: &Header<'_>) -> String {
    header.sender().map_or_else(String::new, |s| s.to_string())
}

#[zbus::interface(name = "io.github.v4sj4n.PolyDrop1")]
impl Bus {
    async fn set_visibility(&self, protocol: String, seconds: u32) -> Result<(), Error> {
        self.ask(|reply| Command::SetVisibility {
            protocol,
            seconds,
            reply,
        })
        .await
    }

    async fn start_discovery(
        &self,
        protocol: String,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        let client = sender(&header);
        self.ask(|reply| Command::Search {
            protocol,
            client,
            on: true,
            reply,
        })
        .await
    }

    async fn stop_discovery(
        &self,
        protocol: String,
        #[zbus(header)] header: Header<'_>,
    ) -> Result<(), Error> {
        let client = sender(&header);
        self.ask(|reply| Command::Search {
            protocol,
            client,
            on: false,
            reply,
        })
        .await
    }

    async fn send_files(&self, device: String, paths: Vec<String>) -> Result<String, Error> {
        self.ask(|reply| Command::Send {
            device,
            paths,
            reply,
        })
        .await
    }

    async fn accept_transfer(&self, id: String) -> Result<(), Error> {
        self.ask(|reply| Command::Accept(id, reply)).await
    }

    async fn reject_transfer(&self, id: String) -> Result<(), Error> {
        self.ask(|reply| Command::Reject(id, reply)).await
    }

    async fn cancel_transfer(&self, id: String) -> Result<(), Error> {
        self.ask(|reply| Command::Cancel(id, reply)).await
    }

    async fn get_history(&self, limit: u32) -> Result<Vec<HistoryEntry>, Error> {
        self.ask(|reply| Command::GetHistory(limit, reply)).await
    }

    async fn clear_history(&self) -> Result<(), Error> {
        self.ask(Command::ClearHistory).await
    }

    #[zbus(property)]
    async fn devices(&self) -> Vec<Device> {
        self.state.lock().offered()
    }

    #[zbus(property)]
    async fn transfers(&self) -> Vec<Transfer> {
        self.state.lock().transfers.clone()
    }

    #[zbus(property)]
    async fn visibility(&self) -> HashMap<String, u64> {
        let state = self.state.lock();
        HashMap::from([
            (QUICK_SHARE.into(), state.visibility.until()),
            (AIRDROP.into(), state.airdrop_visibility.until()),
        ])
    }

    #[zbus(property)]
    async fn capabilities(&self) -> HashMap<String, Capability> {
        HashMap::from([
            (
                QUICK_SHARE.into(),
                Capability {
                    available: true,
                    keeps_wifi: true,
                    experimental: false,
                    reason: None,
                },
            ),
            (AIRDROP.into(), crate::airdrop::capability()),
        ])
    }

    #[zbus(property)]
    async fn device_name(&self) -> String {
        self.state.lock().device_name.clone()
    }

    #[zbus(property)]
    async fn set_device_name(&self, name: String) -> fdo::Result<()> {
        self.set(|reply| Command::SetDeviceName(name, reply)).await
    }

    #[zbus(property)]
    async fn download_dir(&self) -> String {
        let dir = self.state.lock().config.download_dir();
        dir.to_string_lossy().into_owned()
    }

    #[zbus(property)]
    async fn set_download_dir(&self, path: String) -> fdo::Result<()> {
        self.set(|reply| Command::SetDownloadDir(path, reply)).await
    }

    #[zbus(property)]
    async fn history_enabled(&self) -> bool {
        self.state.lock().config.history_enabled
    }

    #[zbus(property)]
    async fn set_history_enabled(&self, enabled: bool) -> fdo::Result<()> {
        self.set(|reply| Command::SetHistoryEnabled(enabled, reply))
            .await
    }

    #[zbus(property)]
    async fn quick_share_enabled(&self) -> bool {
        self.state.lock().config.quick_share_enabled
    }

    #[zbus(property)]
    async fn set_quick_share_enabled(&self, enabled: bool) -> fdo::Result<()> {
        self.set(|reply| Command::SetQuickShareEnabled(enabled, reply))
            .await
    }

    #[zbus(property)]
    async fn allow_unencrypted_hotspot(&self) -> bool {
        self.state.lock().config.allow_unencrypted_hotspot
    }

    #[zbus(property)]
    async fn set_allow_unencrypted_hotspot(&self, enabled: bool) -> fdo::Result<()> {
        self.set(|reply| Command::SetAllowUnencryptedHotspot(enabled, reply))
            .await
    }

    #[zbus(property)]
    async fn airdrop_enabled(&self) -> bool {
        self.state.lock().config.airdrop_enabled
    }

    #[zbus(property)]
    async fn set_airdrop_enabled(&self, enabled: bool) -> fdo::Result<()> {
        self.set(|reply| Command::SetAirdropEnabled(enabled, reply))
            .await
    }

    #[zbus(property)]
    async fn airdrop_status(&self) -> String {
        self.state.lock().airdrop_status.clone()
    }

    #[zbus(signal)]
    async fn transfer_requested(
        emitter: &SignalEmitter<'_>,
        id: &str,
        transfer: Transfer,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn transfer_progress(
        emitter: &SignalEmitter<'_>,
        id: &str,
        done: u64,
        total: u64,
        speed: u64,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn transfer_finished(
        emitter: &SignalEmitter<'_>,
        id: &str,
        state: &str,
        message: &str,
        paths: &[String],
    ) -> zbus::Result<()>;
}

/// The signals as the service sends them. A failure is logged, never returned.
pub struct Signals(InterfaceRef<Bus>);

impl Signals {
    pub fn new(bus: InterfaceRef<Bus>) -> Self {
        Self(bus)
    }

    pub async fn requested(&self, transfer: Transfer) {
        let id = transfer.id.clone();
        log_signal(Bus::transfer_requested(self.0.signal_emitter(), &id, transfer).await);
    }

    pub async fn progress(&self, id: &str, done: u64, total: u64, speed: u64) {
        log_signal(Bus::transfer_progress(self.0.signal_emitter(), id, done, total, speed).await);
    }

    pub async fn finished(&self, transfer: Transfer) {
        let message = transfer.hint.unwrap_or_default();
        let paths = transfer.paths.unwrap_or_default();
        log_signal(
            Bus::transfer_finished(
                self.0.signal_emitter(),
                &transfer.id,
                &transfer.state,
                &message,
                &paths,
            )
            .await,
        );
    }

    pub async fn devices(&self) {
        log_signal(
            self.0
                .get()
                .await
                .devices_changed(self.0.signal_emitter())
                .await,
        );
    }

    pub async fn transfers(&self) {
        log_signal(
            self.0
                .get()
                .await
                .transfers_changed(self.0.signal_emitter())
                .await,
        );
    }

    pub async fn visibility(&self) {
        log_signal(
            self.0
                .get()
                .await
                .visibility_changed(self.0.signal_emitter())
                .await,
        );
    }

    pub async fn airdrop_status(&self) {
        log_signal(
            self.0
                .get()
                .await
                .airdrop_status_changed(self.0.signal_emitter())
                .await,
        );
    }
}

/// A signal that cannot be sent means the bus is gone, and then so are the clients.
fn log_signal(result: zbus::Result<()>) {
    if let Err(e) = result {
        warn!("Cannot send a D-Bus signal: {e}");
    }
}
