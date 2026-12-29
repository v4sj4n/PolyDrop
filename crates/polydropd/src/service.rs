//! Everything the service decides. One task owns it all, so nothing here races:
//! it takes commands from D-Bus and events from the engine, one at a time.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use polydrop_dbus::{
    AIRDROP, Device, Error, HistoryEntry, QUICK_SHARE, TransferState, protocol_name,
};
use tokio::sync::{mpsc, oneshot};
use tracing::{debug, info};

use crate::airdrop::{self, AirDrop, Decision, Update};
use crate::bus::Signals;
use crate::config::ConfigFile;
use crate::history::History;
use crate::quickshare::{Event, QuickShare};
use crate::state::State;

const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

pub type Reply<T> = oneshot::Sender<Result<T, Error>>;

pub enum Command {
    SetVisibility {
        protocol: String,
        seconds: u32,
        reply: Reply<()>,
    },
    Search {
        protocol: String,
        /// The bus name of the client that asks.
        client: String,
        on: bool,
        reply: Reply<()>,
    },
    /// A program left the bus.
    ClientGone(String),
    Send {
        device: String,
        paths: Vec<String>,
        reply: Reply<String>,
    },
    Accept(String, Reply<()>),
    Reject(String, Reply<()>),
    Cancel(String, Reply<()>),
    GetHistory(u32, Reply<Vec<HistoryEntry>>),
    ClearHistory(Reply<()>),
    SetDeviceName(String, Reply<()>),
    SetDownloadDir(String, Reply<()>),
    SetHistoryEnabled(bool, Reply<()>),
    SetQuickShareEnabled(bool, Reply<()>),
    SetAllowUnencryptedHotspot(bool, Reply<()>),
    SetAirdropEnabled(bool, Reply<()>),
}

/// The state, which D-Bus reads for its properties. Only the service changes it.
#[derive(Clone)]
pub struct Shared(Arc<Mutex<State>>);

impl Shared {
    pub fn new(state: State) -> Self {
        Self(Arc::new(Mutex::new(state)))
    }

    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Measures the speed of one transfer between two progress signals.
struct Meter {
    at: Instant,
    done: u64,
}

/// A Quick Share send, ready to go to the engine.
struct Held {
    transfer: String,
    device: String,
    name: String,
    paths: Vec<String>,
}

pub struct Service {
    state: Shared,
    config_file: ConfigFile,
    history: History,
    quick_share: QuickShare,
    signals: Signals,
    airdrop: AirDrop,
    /// Quick Share sends that wait for the AirDrop radio to go off.
    held: Vec<Held>,
    /// When the AirDrop session they interrupted was to end.
    resume_airdrop: Option<u64>,
    /// Clients that want Quick Share devices, also while Quick Share is off.
    searching: HashSet<String>,
    /// Whether the Quick Share engine is searching.
    discovering: bool,
    meters: HashMap<String, Meter>,
    /// What the debug log said last, so it reports changes only.
    logged_devices: Vec<Device>,
    logged_transfers: HashMap<String, String>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Checks the files to send, and returns their names and total size.
fn inspect(paths: &[String]) -> Result<(Vec<String>, u64), Error> {
    if paths.is_empty() {
        return Err(Error::InvalidFile("Choose at least one file.".into()));
    }
    let mut names = Vec::new();
    let mut size = 0;
    for path in paths {
        let path = Path::new(path);
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy()
            .into_owned();
        if !path.is_absolute() {
            return Err(Error::InvalidFile(format!("{name} needs its full path.")));
        }
        // Opening it is the only sure way to know that it can be read.
        let info = std::fs::File::open(path)
            .and_then(|f| f.metadata())
            .map_err(|e| Error::InvalidFile(format!("{name} cannot be read: {e}.")))?;
        if !info.is_file() {
            return Err(Error::InvalidFile(format!(
                "{name} is not a file. Choose individual files."
            )));
        }
        // The engine never finishes a transfer that has an empty file in it.
        if info.len() == 0 {
            return Err(Error::InvalidFile(format!(
                "{name} is empty, so it cannot be sent."
            )));
        }
        size += info.len();
        names.push(name);
    }
    Ok((names, size))
}

fn describe(device: &Device) -> String {
    let protocol = protocol_name(&device.protocol);
    let address = device.id.strip_prefix("airdrop:").unwrap_or(&device.id);
    // The name comes from the other device, so control characters are escaped.
    let line = format!("{protocol} {} {:?} at {address}", device.kind, device.name);
    match device.problem {
        Some(_) => format!("{line}, over Bluetooth only, so files cannot be sent"),
        None => line,
    }
}

/// One line for each device that came, changed or left.
fn device_changes(before: &[Device], after: &[Device]) -> Vec<String> {
    let came = after.iter().filter(|d| !before.contains(d)).map(|d| {
        let known = before.iter().any(|b| b.id == d.id);
        let what = if known { "changed" } else { "found" };
        format!("Device {what}: {}", describe(d))
    });
    let left = before
        .iter()
        .filter(|b| !after.iter().any(|d| d.id == b.id))
        .map(|d| format!("Device gone: {}", describe(d)));
    came.chain(left).collect()
}

impl Service {
    pub fn new(
        state: Shared,
        config_file: ConfigFile,
        history: History,
        quick_share: QuickShare,
        signals: Signals,
    ) -> Self {
        Self {
            state,
            config_file,
            history,
            quick_share,
            signals,
            airdrop: AirDrop::default(),
            held: Vec::new(),
            resume_airdrop: None,
            searching: HashSet::new(),
            discovering: false,
            meters: HashMap::new(),
            logged_devices: Vec::new(),
            logged_transfers: HashMap::new(),
        }
    }

    /// Runs until `stop` finishes.
    pub async fn run(
        &mut self,
        mut commands: mpsc::Receiver<Command>,
        mut events: mpsc::Receiver<Event>,
        stop: impl Future<Output = ()>,
    ) {
        tokio::pin!(stop);
        let mut clock = tokio::time::interval(Duration::from_secs(1));
        clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        airdrop::tidy().await;
        loop {
            // Without a deadline to watch, the service sleeps until something happens.
            let deadline = {
                let state = self.state.lock();
                state.visibility.is_visible()
                    || state.airdrop_visibility.is_visible()
                    || !state.unanswered().is_empty()
            };
            tokio::select! {
                () = &mut stop => break,
                Some(command) = commands.recv() => self.command(command).await,
                update = self.airdrop.next() => self.air_event(update).await,
                Some(event) = events.recv() => self.event(event).await,
                _ = clock.tick(), if deadline => self.tick().await,
            }
        }
        self.airdrop.shutdown().await;
        // The engine can wait for open connections, so it gets a limit.
        let _ = tokio::time::timeout(Duration::from_secs(3), self.quick_share.stop()).await;
    }

    async fn command(&mut self, command: Command) {
        // A client that went away without waiting for its answer is not a problem.
        match command {
            Command::SetVisibility {
                protocol,
                seconds,
                reply,
            } => {
                let _ = reply.send(self.set_visibility(&protocol, seconds).await);
            }
            Command::Search {
                protocol,
                client,
                on,
                reply,
            } => {
                let _ = reply.send(self.search(&protocol, client, on).await);
            }
            Command::ClientGone(client) => {
                if self.airdrop.clients.contains(&client) {
                    let _ = self.search(AIRDROP, client.clone(), false).await;
                }
                if self.searching.contains(&client) {
                    let _ = self.search(QUICK_SHARE, client, false).await;
                }
            }
            Command::Send {
                device,
                paths,
                reply,
            } => {
                let _ = reply.send(self.send(&device, paths).await);
            }
            Command::Accept(id, reply) => {
                let _ = reply.send(self.accept(&id).await);
            }
            Command::Reject(id, reply) => {
                let _ = reply.send(self.decline(&id, TransferState::Declined).await);
            }
            Command::Cancel(id, reply) => {
                let _ = reply.send(self.cancel(&id).await);
            }
            Command::GetHistory(limit, reply) => {
                let _ = reply.send(Ok(self
                    .history
                    .newest(usize::try_from(limit).unwrap_or(usize::MAX))));
            }
            Command::ClearHistory(reply) => {
                self.history.clear();
                let _ = reply.send(Ok(()));
            }
            Command::SetDeviceName(name, reply) => {
                let _ = reply.send(self.set_device_name(&name).await);
            }
            Command::SetDownloadDir(path, reply) => {
                let _ = reply.send(self.set_download_dir(path).await);
            }
            Command::SetHistoryEnabled(enabled, reply) => {
                let mut config = self.state.lock().config.clone();
                config.history_enabled = enabled;
                let _ = reply.send(self.save(config));
            }
            Command::SetQuickShareEnabled(enabled, reply) => {
                let _ = reply.send(self.set_quick_share_enabled(enabled).await);
            }
            Command::SetAllowUnencryptedHotspot(enabled, reply) => {
                let mut config = self.state.lock().config.clone();
                config.allow_unencrypted_hotspot = enabled;
                let saved = self.save(config);
                if saved.is_ok() {
                    self.quick_share.set_allow_unencrypted_hotspot(enabled);
                }
                let _ = reply.send(saved);
            }
            Command::SetAirdropEnabled(enabled, reply) => {
                let _ = reply.send(self.set_airdrop_enabled(enabled).await);
            }
        }
    }

    async fn devices_changed(&mut self) {
        let devices = self.state.lock().devices.clone();
        let changes = device_changes(&self.logged_devices, &devices);
        if !changes.is_empty() {
            for change in changes {
                debug!("{change}");
            }
            let count = |protocol| {
                devices
                    .iter()
                    .filter(|d| d.protocol == protocol && d.problem.is_none())
                    .count()
            };
            debug!(
                "Available devices: {} on Quick Share, {} on AirDrop",
                count(QUICK_SHARE),
                count(AIRDROP)
            );
            self.logged_devices = devices;
        }
        self.signals.devices().await;
    }

    async fn transfers_changed(&mut self) {
        let transfers = self.state.lock().transfers.clone();
        for t in &transfers {
            if self.logged_transfers.get(&t.id) != Some(&t.state) {
                debug!(
                    "Transfer {}: {} {}, {:?}, {} files, {} bytes, {}",
                    t.id,
                    protocol_name(&t.protocol),
                    t.direction,
                    t.device,
                    t.files.len(),
                    t.size,
                    t.state
                );
            }
        }
        self.logged_transfers = transfers.into_iter().map(|t| (t.id, t.state)).collect();
        self.signals.transfers().await;
    }

    async fn set_quick_share_enabled(&mut self, enabled: bool) -> Result<(), Error> {
        let mut config = self.state.lock().config.clone();
        config.quick_share_enabled = enabled;
        self.save(config)?;
        if !enabled {
            self.state.lock().visibility = Default::default();
            // This declines requests that still wait for an answer.
            self.apply_visibility().await;
            let running = self.state.lock().active(QUICK_SHARE);
            for id in running {
                let _ = self.cancel(&id).await;
            }
        }
        self.apply_discovery().await
    }

    /// Searches while Quick Share is on and a client wants its devices.
    async fn apply_discovery(&mut self) -> Result<(), Error> {
        let on = self.state.lock().config.quick_share_enabled && !self.searching.is_empty();
        if on == self.discovering {
            return Ok(());
        }
        self.quick_share
            .set_discovery(on)
            .map_err(|e| Error::Unavailable(format!("Cannot search for devices: {e:#}.")))?;
        self.discovering = on;
        debug!(
            "Quick Share search {}",
            if on { "started" } else { "stopped" }
        );
        // What was found before may have moved or left.
        self.state
            .lock()
            .devices
            .retain(|d| d.protocol != QUICK_SHARE);
        self.devices_changed().await;
        Ok(())
    }

    fn check_airdrop(&self) -> Result<(), Error> {
        if let Some(reason) = airdrop::capability().reason {
            return Err(Error::Unavailable(reason));
        }
        let state = self.state.lock();
        if !state.config.airdrop_enabled {
            return Err(Error::Unavailable(
                "Enable experimental AirDrop in Settings or run polydrop airdrop on.".into(),
            ));
        }
        if !state.active(QUICK_SHARE).is_empty() {
            return Err(Error::Busy(
                "Wait for the Quick Share transfer to finish before starting AirDrop.".into(),
            ));
        }
        Ok(())
    }

    async fn set_airdrop_enabled(&mut self, enabled: bool) -> Result<(), Error> {
        if enabled && let Some(reason) = airdrop::capability().reason {
            return Err(Error::Unavailable(reason));
        }
        let mut config = self.state.lock().config.clone();
        config.airdrop_enabled = enabled;
        self.save(config)?;
        if !enabled {
            self.resume_airdrop = None;
            self.hide_airdrop(String::new()).await;
        }
        Ok(())
    }

    async fn show_airdrop(&mut self, seconds: u32) -> Result<(), Error> {
        if seconds == 0 {
            self.resume_airdrop = None;
            self.hide_airdrop(String::new()).await;
            return Ok(());
        }
        if seconds > 600 {
            return Err(Error::NotSupported(
                "AirDrop can run for up to 10 minutes.".into(),
            ));
        }
        self.check_airdrop()?;
        if self.airdrop.running() {
            return Err(Error::Busy("An AirDrop session is already active.".into()));
        }
        rqs_lib::set_airdrop_active(true);
        self.airdrop.start(self.state.clone(), seconds);
        self.state.lock().airdrop_status = "starting".into();
        self.signals.airdrop_status().await;
        Ok(())
    }

    async fn hide_airdrop(&mut self, reason: String) {
        self.airdrop.stop();
        let ids = {
            let mut state = self.state.lock();
            state.airdrop_visibility = Default::default();
            state.airdrop_status = if self.airdrop.running() && reason.is_empty() {
                "stopping".into()
            } else {
                reason
            };
            state.devices.retain(|d| d.protocol != AIRDROP);
            state.active(AIRDROP)
        };
        for id in ids {
            self.end(&id, TransferState::Cancelled, vec![]).await;
        }
        self.signals.airdrop_status().await;
        self.signals.visibility().await;
        self.devices_changed().await;
    }

    async fn air_event(&mut self, event: Update) {
        match event {
            Update::Ready(index, seconds) => {
                {
                    let mut state = self.state.lock();
                    if state.airdrop_status != "starting" {
                        return;
                    }
                    state.airdrop_status.clear();
                    let _ = state.airdrop_visibility.set(seconds, now());
                }
                self.airdrop.ready(index);
                self.signals.airdrop_status().await;
                self.signals.visibility().await;
            }
            Update::Stopped(reason) => {
                self.airdrop.stopped();
                rqs_lib::set_airdrop_active(false);
                let previous = self.state.lock().airdrop_status.clone();
                let reason =
                    if reason.is_empty() && !matches!(previous.as_str(), "starting" | "stopping") {
                        previous
                    } else {
                        reason
                    };
                if !reason.is_empty() {
                    tracing::warn!("{reason}");
                }
                self.hide_airdrop(reason).await;
                self.send_held().await;
                self.continue_airdrop().await;
            }
            Update::SearchFailed => {
                if !self.airdrop.clients.is_empty() {
                    self.hide_airdrop(
                        "Could not search for AirDrop devices. Check omdrop-awdl and polkit."
                            .into(),
                    )
                    .await;
                }
            }
            Update::Devices(devices) => {
                if self.airdrop.clients.is_empty() {
                    return;
                }
                {
                    let mut state = self.state.lock();
                    state.devices.retain(|d| d.protocol != AIRDROP);
                    state.devices.extend(devices);
                    state
                        .devices
                        .sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
                }
                self.devices_changed().await;
            }
            Update::Request(request, reply) => {
                let engine_id = request.engine_id.clone();
                let listed = self.state.lock().request(request, now());
                if let Ok(transfer) = listed {
                    self.airdrop.incoming.insert(engine_id, reply);
                    self.transfers_changed().await;
                    self.signals.requested(transfer).await;
                } else {
                    let _ = reply.send(Decision::Decline);
                }
            }
            Update::Started(id) => {
                if self.state.lock().engine_id(&id).is_ok() {
                    // The phone stays for the transfer without being called.
                    self.airdrop.rest();
                    self.state.lock().start(&id);
                    self.transfers_changed().await;
                }
            }
            Update::Progress(key, done) => {
                if let Some(id) = self.air_transfer(&key) {
                    self.progress(&id, done).await;
                }
            }
            Update::Ended(key, result, paths) => {
                if let Some(id) = self.air_transfer(&key) {
                    // One that did not arrive may be tried again.
                    let again =
                        result != TransferState::Completed && !key.starts_with("airdrop:in:");
                    self.end(&id, result, paths).await;
                    if again && self.state.lock().active(AIRDROP).is_empty() {
                        self.airdrop.wake();
                    }
                }
            }
        }
    }

    // The service allocates IDs before sending. For incoming requests the
    // connection exists first, and has its own ID until the request is listed.
    fn air_transfer(&self, key: &str) -> Option<String> {
        let mut state = self.state.lock();
        if key.starts_with("airdrop:in:") {
            state.by_engine_id(key).map(|t| t.id.clone())
        } else {
            state.engine_id(key).ok().map(|_| key.to_owned())
        }
    }

    async fn set_visibility(&mut self, protocol: &str, seconds: u32) -> Result<(), Error> {
        match protocol {
            AIRDROP => return self.show_airdrop(seconds).await,
            QUICK_SHARE => {}
            _ => return Err(Error::NotSupported(format!("Unknown protocol {protocol}."))),
        }
        if seconds != 0 && !self.state.lock().config.quick_share_enabled {
            return Err(Error::Unavailable(
                "Turn on Quick Share in Settings or run polydrop quick-share on.".into(),
            ));
        }
        self.state.lock().visibility.set(seconds, now())?;
        self.apply_visibility().await;
        Ok(())
    }

    async fn apply_visibility(&mut self) {
        let visible = self.state.lock().visibility.is_visible();
        self.quick_share.set_visible(visible);
        if !visible {
            let unanswered = self.state.lock().unanswered();
            for id in unanswered {
                if self.state.lock().is_airdrop(&id) {
                    continue;
                }
                let _ = self.decline(&id, TransferState::Declined).await;
            }
        }
        self.signals.visibility().await;
    }

    async fn search(&mut self, protocol: &str, client: String, on: bool) -> Result<(), Error> {
        if protocol == AIRDROP {
            if on {
                if !self.airdrop.running() || self.state.lock().airdrop_status == "stopping" {
                    return Err(Error::Unavailable(
                        "Show this computer on AirDrop first.".into(),
                    ));
                }
                self.airdrop.clients.insert(client);
            } else {
                self.airdrop.clients.remove(&client);
            }
            self.airdrop.refresh_search();
            if on {
                self.airdrop.wake();
            }
            if self.airdrop.clients.is_empty() {
                self.state.lock().devices.retain(|d| d.protocol != AIRDROP);
                self.devices_changed().await;
            }
            return Ok(());
        }
        if protocol != QUICK_SHARE {
            return Err(Error::NotSupported(format!("Unknown protocol {protocol}.")));
        }
        if on {
            self.searching.insert(client);
        } else {
            self.searching.remove(&client);
        }
        self.apply_discovery().await
    }

    async fn send(&mut self, device: &str, paths: Vec<String>) -> Result<String, Error> {
        let (names, size) = inspect(&paths)?;
        let transfer = self.state.lock().send(device, names, size)?;
        if transfer.protocol == AIRDROP {
            let name = self.state.lock().device_name.clone();
            if let Err(e) = self.airdrop.send(&transfer, device, name, paths) {
                self.end(&transfer.id, TransferState::Failed, vec![]).await;
                return Err(e);
            }
        } else {
            let held = Held {
                transfer: transfer.id.clone(),
                device: device.to_owned(),
                name: transfer.device,
                paths,
            };
            if self.makes_room(&held.name, size) {
                // Its end sends what is held.
                self.held.push(held);
                self.pause_airdrop().await;
            } else {
                self.send_now(held).await?;
            }
        }
        self.transfers_changed().await;
        Ok(transfer.id)
    }

    /// Whether AirDrop should step aside for this Quick Share send. Both use the
    /// one Wi-Fi adapter, and a large file is many times faster without it.
    fn makes_room(&self, name: &str, size: u64) -> bool {
        self.airdrop.running()
            && airdrop::turns_off()
            && self.state.lock().active(AIRDROP).is_empty()
            && rqs_lib::worth_a_direct_link(name, size)
    }

    async fn pause_airdrop(&mut self) {
        if self.resume_airdrop.is_none() {
            // It has no end yet while it starts.
            let until = self.state.lock().airdrop_visibility.until();
            self.resume_airdrop = Some(if until == 0 { now() + 600 } else { until });
            debug!("AirDrop paused for a Quick Share transfer");
        }
        self.hide_airdrop(String::new()).await;
    }

    async fn send_held(&mut self) {
        for held in std::mem::take(&mut self.held) {
            if let Err(e) = self.send_now(held).await {
                tracing::warn!("{e}");
            }
        }
    }

    async fn send_now(&mut self, held: Held) -> Result<(), Error> {
        if let Err(e) = self
            .quick_share
            .send(&held.device, &held.name, held.paths)
            .await
        {
            self.end(&held.transfer, TransferState::Failed, vec![])
                .await;
            return Err(Error::Unavailable(format!("{e:#}.")));
        }
        Ok(())
    }

    /// Give AirDrop back what is left of its time after the last Quick Share
    /// transfer.
    async fn continue_airdrop(&mut self) {
        // Its end, still to come, calls this again.
        if self.airdrop.running()
            || !self.held.is_empty()
            || !self.state.lock().active(QUICK_SHARE).is_empty()
        {
            return;
        }
        let Some(until) = self.resume_airdrop.take() else {
            return;
        };
        // Starting the radio takes about half a minute.
        let left = u32::try_from(until.saturating_sub(now())).unwrap_or(0);
        if left > 60
            && let Err(e) = self.show_airdrop(left.min(600)).await
        {
            tracing::warn!("AirDrop stays off: {e}");
        }
    }

    async fn accept(&mut self, id: &str) -> Result<(), Error> {
        let engine_id = self.state.lock().waiting_request(id)?;
        if self.state.lock().is_airdrop(id) {
            self.airdrop
                .incoming
                .get(&engine_id)
                .and_then(|tx| tx.send(Decision::Accept).ok())
                .ok_or_else(|| Error::NotFound("The AirDrop sender has left.".into()))?;
        } else {
            self.quick_share.accept(&engine_id);
        }
        self.state.lock().start(id);
        self.transfers_changed().await;
        Ok(())
    }

    async fn decline(&mut self, id: &str, state: TransferState) -> Result<(), Error> {
        let engine_id = self.state.lock().waiting_request(id)?;
        if let Some(tx) = self.airdrop.incoming.get(&engine_id) {
            let _ = tx.send(Decision::Decline);
        } else {
            self.quick_share.reject(&engine_id);
        }
        self.end(id, state, vec![]).await;
        Ok(())
    }

    async fn cancel(&mut self, id: &str) -> Result<(), Error> {
        if self.state.lock().waiting_request(id).is_ok() {
            return self.decline(id, TransferState::Declined).await;
        }
        if let Some(held) = self.held.iter().position(|h| h.transfer == id) {
            self.held.remove(held);
            self.end(id, TransferState::Cancelled, vec![]).await;
            self.continue_airdrop().await;
            return Ok(());
        }
        // The engine confirms with an event once it has cleaned up.
        let engine_id = self.state.lock().engine_id(id)?.to_owned();
        if self.state.lock().is_airdrop(id) {
            if let Some(tx) = self.airdrop.incoming.get(&engine_id) {
                let _ = tx.send(Decision::Cancel);
            }
            self.end(id, TransferState::Cancelled, vec![]).await;
        } else {
            self.quick_share.cancel(&engine_id);
        }
        Ok(())
    }

    fn save(&mut self, config: crate::config::Config) -> Result<(), Error> {
        self.config_file
            .save(&config)
            .map_err(|e| Error::Unavailable(format!("{e:#}")))?;
        self.state.lock().config = config;
        Ok(())
    }

    async fn set_device_name(&mut self, name: &str) -> Result<(), Error> {
        let name = Some(name.trim().to_owned()).filter(|n| !n.is_empty());
        let mut config = self.state.lock().config.clone();
        config.device_name = name.clone();
        self.save(config)?;
        self.quick_share.set_device_name(name);
        self.state.lock().device_name = rqs_lib::device_name();

        Ok(())
    }

    async fn set_download_dir(&mut self, path: String) -> Result<(), Error> {
        let path = PathBuf::from(path);
        if !path.is_absolute() || !path.is_dir() {
            return Err(Error::InvalidFile(
                "The download folder does not exist.".into(),
            ));
        }
        let mut config = self.state.lock().config.clone();
        config.download_dir = Some(path.clone());
        self.save(config)?;
        self.quick_share.set_download_dir(&path);

        Ok(())
    }

    async fn event(&mut self, event: Event) {
        match event {
            Event::DeviceFound(device) => {
                // The engine can still report one just after the search stops.
                if !self.discovering {
                    return;
                }
                {
                    let mut state = self.state.lock();
                    state.devices.retain(|d| d.id != device.id);
                    state.devices.push(device);
                    state
                        .devices
                        .sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
                }
                self.devices_changed().await;
            }
            Event::DeviceGone(id) => {
                self.state.lock().devices.retain(|d| d.id != id);
                self.devices_changed().await;
            }
            Event::Requested(request) => {
                let engine_id = request.engine_id.clone();
                let listed = self.state.lock().request(request, now());
                match listed {
                    Ok(transfer) => {
                        self.transfers_changed().await;
                        self.signals.requested(transfer).await;
                    }
                    Err(reason) => {
                        info!("Declined a request without asking: {reason}");
                        self.quick_share.reject(&engine_id);
                    }
                }
            }
            Event::TextOffered(engine_id) => {
                info!("Declined text or a link, which this version does not take");
                self.quick_share.reject(&engine_id);
            }
            Event::Code(engine_id, code) => {
                self.state.lock().outgoing_prompt(&engine_id, code);
                self.transfers_changed().await;
            }
            Event::Started(engine_id, route) => {
                use rqs_lib::channel::SendRoute;
                if let Some(t) = self.state.lock().by_engine_id(&engine_id) {
                    t.state = TransferState::Transferring.as_str().into();
                    t.expires = None;
                    t.hint = route.map(|r| {
                        match r {
                            SendRoute::JoiningHotspot => "Joining phone hotspot…",
                            SendRoute::Bluetooth => "Bluetooth",
                            SendRoute::Lan => "Encrypted LAN",
                            SendRoute::EncryptedHotspot => "Encrypted hotspot",
                            SendRoute::WifiOnlyHotspot => "Hotspot · Wi-Fi protection only",
                        }
                        .to_owned()
                    });
                }
                self.transfers_changed().await;
            }
            Event::Progress(engine_id, done) => {
                let id = self
                    .state
                    .lock()
                    .by_engine_id(&engine_id)
                    .map(|t| t.id.clone());
                if let Some(id) = id {
                    self.progress(&id, done).await;
                }
            }
            Event::Ended(engine_id, state, paths) => {
                let id = self
                    .state
                    .lock()
                    .by_engine_id(&engine_id)
                    .map(|t| t.id.clone());
                if let Some(id) = id {
                    self.end(&id, state, paths).await;
                    self.continue_airdrop().await;
                }
            }
        }
    }

    async fn progress(&mut self, id: &str, done: u64) {
        let (id, size) = {
            let mut state = self.state.lock();
            let Some(transfer) = state.transfers.iter_mut().find(|t| t.id == id) else {
                return;
            };
            transfer.done = done;
            (transfer.id.clone(), transfer.size)
        };
        let now = Instant::now();
        let meter = self
            .meters
            .entry(id.clone())
            .or_insert(Meter { at: now, done });
        let elapsed = now.duration_since(meter.at);
        if elapsed < PROGRESS_INTERVAL && done < size {
            return;
        }
        let speed = done.saturating_sub(meter.done) as f64 / elapsed.as_secs_f64().max(0.001);
        *meter = Meter { at: now, done };
        self.signals.progress(&id, done, size, speed as u64).await;
    }

    async fn end(&mut self, id: &str, state: TransferState, paths: Vec<String>) {
        self.meters.remove(id);
        let (ended, keep) = {
            let mut shared = self.state.lock();
            if let Ok(engine_id) = shared.engine_id(id) {
                self.airdrop.forget(id, engine_id);
            }
            (
                shared.finish(id, state, paths),
                shared.config.history_enabled,
            )
        };
        let Some(transfer) = ended else { return };
        if keep {
            self.history.add(&transfer, now());
        }
        self.transfers_changed().await;
        self.signals.finished(transfer).await;
    }

    async fn tick(&mut self) {
        let (hide, overdue) = {
            let mut state = self.state.lock();
            (state.visibility.expire(now()), state.overdue(now()))
        };
        for id in overdue {
            let _ = self.decline(&id, TransferState::Expired).await;
        }
        if self.state.lock().airdrop_visibility.expire(now()) {
            self.hide_airdrop(String::new()).await;
        }
        if hide {
            self.apply_visibility().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_changes_name_the_protocol() {
        let device = |id: &str, name: &str, protocol: &str| Device {
            id: id.into(),
            name: name.into(),
            kind: "phone".into(),
            protocol: protocol.into(),
            problem: None,
        };
        let galaxy = device("10.0.0.2:5000", "Galaxy", QUICK_SHARE);
        let iphone = device("airdrop:[fe80::1%6]:8770", "iPhone\n", AIRDROP);
        assert_eq!(
            device_changes(std::slice::from_ref(&galaxy), std::slice::from_ref(&iphone)),
            [
                r#"Device found: AirDrop phone "iPhone\n" at [fe80::1%6]:8770"#,
                r#"Device gone: Quick Share phone "Galaxy" at 10.0.0.2:5000"#,
            ]
        );
        let renamed = Device {
            name: "Pixel".into(),
            ..galaxy.clone()
        };
        assert_eq!(
            device_changes(std::slice::from_ref(&galaxy), &[renamed]),
            [r#"Device changed: Quick Share phone "Pixel" at 10.0.0.2:5000"#]
        );
        assert!(
            device_changes(std::slice::from_ref(&galaxy), std::slice::from_ref(&galaxy)).is_empty()
        );
    }

    #[test]
    fn only_readable_files_with_full_paths_are_sent() {
        let dir = std::env::temp_dir().join(format!("polydrop-inspect-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "hello").unwrap();
        let path = |p: &Path| p.to_string_lossy().into_owned();

        let (names, size) = inspect(&[path(&file), path(&file)]).unwrap();
        assert_eq!(
            (names.as_slice(), size),
            (&["a.txt".into(), "a.txt".into()][..], 10)
        );

        let empty = dir.join("empty.txt");
        std::fs::write(&empty, "").unwrap();
        for bad in [
            "a.txt".into(),
            path(&dir),
            path(&dir.join("missing")),
            path(&empty),
        ] {
            assert!(matches!(inspect(&[bad]), Err(Error::InvalidFile(_))));
        }
        assert!(inspect(&[]).is_err());
    }
}
