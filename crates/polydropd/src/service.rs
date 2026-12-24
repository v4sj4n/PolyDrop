//! Everything the service decides. One task owns it all, so nothing here races:
//! it takes commands from D-Bus and events from the engine, one at a time.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use polydrop_dbus::{AIRDROP, Error, HistoryEntry, QUICK_SHARE, TransferState};
use tokio::sync::{mpsc, oneshot};
use tracing::info;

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

pub struct Service {
    state: Shared,
    config_file: ConfigFile,
    history: History,
    quick_share: QuickShare,
    signals: Signals,
    searching: HashSet<String>,
    meters: HashMap<String, Meter>,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Phase 1 has Quick Share only.
fn require_quick_share(protocol: &str) -> Result<(), Error> {
    match protocol {
        QUICK_SHARE => Ok(()),
        AIRDROP => Err(Error::Unavailable(
            "AirDrop is not part of this version.".into(),
        )),
        _ => Err(Error::NotSupported(format!(
            "Unknown protocol \"{protocol}\"."
        ))),
    }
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
                "{name} is not a file. Quick Share sends files, not folders."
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
            searching: HashSet::new(),
            meters: HashMap::new(),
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
        loop {
            // Without a deadline to watch, the service sleeps until something happens.
            let deadline = {
                let state = self.state.lock();
                state.visibility.is_visible() || !state.unanswered().is_empty()
            };
            tokio::select! {
                () = &mut stop => break,
                Some(command) = commands.recv() => self.command(command).await,
                Some(event) = events.recv() => self.event(event).await,
                _ = clock.tick(), if deadline => self.tick().await,
            }
        }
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
                let saved = self.save(config);
                if saved.is_ok() {
                    self.signals.history_enabled().await;
                }
                let _ = reply.send(saved);
            }
        }
    }

    async fn set_visibility(&mut self, protocol: &str, seconds: u32) -> Result<(), Error> {
        require_quick_share(protocol)?;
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
                let _ = self.decline(&id, TransferState::Declined).await;
            }
        }
        self.signals.visibility().await;
    }

    async fn search(&mut self, protocol: &str, client: String, on: bool) -> Result<(), Error> {
        require_quick_share(protocol)?;
        let before = !self.searching.is_empty();
        if on {
            self.searching.insert(client);
        } else {
            self.searching.remove(&client);
        }
        let after = !self.searching.is_empty();
        if before != after {
            self.quick_share
                .set_discovery(after)
                .map_err(|e| Error::Unavailable(format!("Cannot search for devices: {e:#}.")))?;
            // What was found before may have moved or left.
            self.state.lock().devices.clear();
            self.signals.devices().await;
        }
        Ok(())
    }

    async fn send(&mut self, device: &str, paths: Vec<String>) -> Result<String, Error> {
        let (names, size) = inspect(&paths)?;
        let transfer = self.state.lock().send(device, names, size)?;
        if let Err(e) = self.quick_share.send(device, &transfer.device, paths).await {
            self.end(&transfer.id, TransferState::Failed, vec![]).await;
            return Err(Error::Unavailable(format!("{e:#}.")));
        }
        self.signals.transfers().await;
        Ok(transfer.id)
    }

    async fn accept(&mut self, id: &str) -> Result<(), Error> {
        let engine_id = self.state.lock().waiting_request(id)?;
        self.quick_share.accept(&engine_id);
        self.state.lock().start(id);
        self.signals.transfers().await;
        Ok(())
    }

    async fn decline(&mut self, id: &str, state: TransferState) -> Result<(), Error> {
        let engine_id = self.state.lock().waiting_request(id)?;
        self.quick_share.reject(&engine_id);
        self.end(id, state, vec![]).await;
        Ok(())
    }

    async fn cancel(&mut self, id: &str) -> Result<(), Error> {
        if self.state.lock().waiting_request(id).is_ok() {
            return self.decline(id, TransferState::Declined).await;
        }
        // The engine confirms with an event once it has cleaned up.
        let engine_id = self.state.lock().engine_id(id)?.to_owned();
        self.quick_share.cancel(&engine_id);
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
        self.signals.device_name().await;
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
        self.signals.download_dir().await;
        Ok(())
    }

    async fn event(&mut self, event: Event) {
        match event {
            Event::DeviceFound(device) => {
                {
                    let mut state = self.state.lock();
                    state.devices.retain(|d| d.id != device.id);
                    state.devices.push(device);
                    state
                        .devices
                        .sort_by(|a, b| (&a.name, &a.id).cmp(&(&b.name, &b.id)));
                }
                self.signals.devices().await;
            }
            Event::DeviceGone(id) => {
                self.state.lock().devices.retain(|d| d.id != id);
                self.signals.devices().await;
            }
            Event::Requested(request) => {
                let engine_id = request.engine_id.clone();
                let listed = self.state.lock().request(request, now());
                match listed {
                    Ok(transfer) => {
                        self.signals.transfers().await;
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
                if let Some(transfer) = self.state.lock().by_engine_id(&engine_id) {
                    transfer.code = code;
                }
                self.signals.transfers().await;
            }
            Event::Started(engine_id) => {
                {
                    let mut state = self.state.lock();
                    let id = state.by_engine_id(&engine_id).map(|t| t.id.clone());
                    if let Some(id) = id {
                        state.start(&id);
                    }
                }
                self.signals.transfers().await;
            }
            Event::Progress(engine_id, done) => self.progress(&engine_id, done).await,
            Event::Ended(engine_id, state, paths) => {
                let id = self
                    .state
                    .lock()
                    .by_engine_id(&engine_id)
                    .map(|t| t.id.clone());
                if let Some(id) = id {
                    self.end(&id, state, paths).await;
                }
            }
        }
    }

    async fn progress(&mut self, engine_id: &str, done: u64) {
        let (id, size) = {
            let mut state = self.state.lock();
            let Some(transfer) = state.by_engine_id(engine_id) else {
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
        if elapsed < PROGRESS_INTERVAL {
            return;
        }
        let speed = done.saturating_sub(meter.done) as f64 / elapsed.as_secs_f64();
        *meter = Meter { at: now, done };
        self.signals.progress(&id, done, size, speed as u64).await;
    }

    async fn end(&mut self, id: &str, state: TransferState, paths: Vec<String>) {
        self.meters.remove(id);
        let (ended, keep) = {
            let mut shared = self.state.lock();
            (
                shared.finish(id, state, paths),
                shared.config.history_enabled,
            )
        };
        let Some(transfer) = ended else { return };
        if keep {
            self.history.add(&transfer, now());
        }
        self.signals.transfers().await;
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
        if hide {
            self.apply_visibility().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn airdrop_is_refused_with_a_reason() {
        assert!(require_quick_share(QUICK_SHARE).is_ok());
        assert!(matches!(
            require_quick_share(AIRDROP),
            Err(Error::Unavailable(_))
        ));
        assert!(matches!(
            require_quick_share("fax"),
            Err(Error::NotSupported(_))
        ));
    }
}
