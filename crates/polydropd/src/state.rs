//! The device and transfer lists. Plain data, with no network or D-Bus.

use std::collections::HashMap;

use polydrop_dbus::{AIRDROP, Device, Error, QUICK_SHARE, Transfer, TransferState};

use crate::config::Config;
use crate::visibility::Visibility;

/// Seconds to answer a request before it is declined.
pub const ANSWER_SECONDS: u64 = 30;
const PENDING_LIMIT: usize = 5;
/// Finished transfers that stay listed, so a window opened late still shows them.
const FINISHED_LIMIT: usize = 20;

pub struct State {
    pub config: Config,
    pub device_name: String,
    pub visibility: Visibility,
    pub airdrop_visibility: Visibility,
    pub airdrop_status: String,
    pub devices: Vec<Device>,
    /// Oldest first.
    pub transfers: Vec<Transfer>,
    /// The engine's ID of each running transfer, by our ID. The engine reuses its
    /// IDs, so they never leave the service.
    engine_ids: HashMap<String, String>,
    last_id: u64,
}

/// What the engine says about a file someone wants to send here.
pub struct Request {
    pub protocol: &'static str,
    pub engine_id: String,
    pub device: String,
    pub files: Vec<String>,
    pub size: u64,
    pub code: Option<String>,
}

impl State {
    pub fn new(config: Config, device_name: String) -> Self {
        Self {
            config,
            device_name,
            visibility: Visibility::default(),
            airdrop_visibility: Visibility::default(),
            airdrop_status: String::new(),
            devices: Vec::new(),
            transfers: Vec::new(),
            engine_ids: HashMap::new(),
            last_id: 0,
        }
    }

    /// Lists an incoming request, or says why it is declined without asking.
    pub fn request(&mut self, request: Request, now: u64) -> Result<Transfer, &'static str> {
        let visibility = match request.protocol {
            AIRDROP => &self.airdrop_visibility,
            QUICK_SHARE => &self.visibility,
            _ => return Err("unknown protocol"),
        };
        if visibility.until() <= now {
            return Err("this computer is hidden");
        }
        let waiting = || {
            self.transfers
                .iter()
                .filter(|t| t.is_incoming() && t.state() == TransferState::Waiting)
        };
        if waiting().any(|t| t.protocol == request.protocol && t.device == request.device) {
            return Err("this sender already has a request waiting");
        }
        if waiting().count() >= PENDING_LIMIT {
            return Err("too many requests are waiting");
        }
        Ok(self.add(
            request.engine_id,
            Transfer {
                protocol: request.protocol.into(),
                direction: "incoming".into(),
                device: request.device,
                files: request.files,
                size: request.size,
                code: request.code,
                expires: Some(now + ANSWER_SECONDS),
                ..Default::default()
            },
        ))
    }

    /// The devices to offer. An Android phone in range of both protocols is left
    /// out on AirDrop: Quick Share is about three times as fast, and AirDrop
    /// makes a Galaxy leave its own Wi-Fi for the time it takes.
    pub fn offered(&self) -> Vec<Device> {
        let on_quick_share = |name: &str| {
            self.devices
                .iter()
                .any(|d| d.protocol == QUICK_SHARE && d.problem.is_none() && d.name == name)
        };
        self.devices
            .iter()
            // Android picks a random port. Apple devices use 8770.
            .filter(|d| {
                d.protocol != AIRDROP || d.id.ends_with(":8770") || !on_quick_share(&d.name)
            })
            .cloned()
            .collect()
    }

    /// Lists an outgoing transfer. The engine uses the device ID for it.
    pub fn send(
        &mut self,
        device_id: &str,
        files: Vec<String>,
        size: u64,
    ) -> Result<Transfer, Error> {
        let Some(device) = self.devices.iter().find(|d| d.id == device_id) else {
            return Err(Error::NotFound(
                "That device is no longer nearby. Wait for it to appear again.".into(),
            ));
        };
        if let Some(problem) = &device.problem {
            return Err(Error::Unavailable(problem.clone()));
        }
        let protocol = device.protocol.clone();
        let device = device.name.clone();
        if self.engine_ids.values().any(|id| id == device_id) {
            return Err(Error::Busy(format!(
                "{device} already has a transfer running."
            )));
        }
        Ok(self.add(
            device_id.to_owned(),
            Transfer {
                protocol,
                direction: "outgoing".into(),
                device,
                files,
                size,
                ..Default::default()
            },
        ))
    }

    fn add(&mut self, engine_id: String, transfer: Transfer) -> Transfer {
        self.last_id += 1;
        let transfer = Transfer {
            id: self.last_id.to_string(),
            state: TransferState::Waiting.as_str().into(),
            ..transfer
        };
        self.engine_ids.insert(transfer.id.clone(), engine_id);
        self.transfers.push(transfer.clone());
        transfer
    }

    pub fn active(&self, protocol: &str) -> Vec<String> {
        self.transfers
            .iter()
            .filter(|t| t.protocol == protocol && !t.state().is_over())
            .map(|t| t.id.clone())
            .collect()
    }

    pub fn is_airdrop(&self, id: &str) -> bool {
        self.transfers
            .iter()
            .any(|t| t.id == id && t.protocol == AIRDROP)
    }

    /// The engine's ID of a running transfer.
    pub fn engine_id(&self, id: &str) -> Result<&str, Error> {
        self.engine_ids
            .get(id)
            .map(String::as_str)
            .ok_or_else(|| Error::NotFound(format!("There is no running transfer {id}.")))
    }

    /// The running transfer that the engine is talking about.
    pub fn by_engine_id(&mut self, engine_id: &str) -> Option<&mut Transfer> {
        let (id, _) = self.engine_ids.iter().find(|(_, e)| *e == engine_id)?;
        self.transfers.iter_mut().find(|t| t.id == *id)
    }

    /// The engine's ID of a request that still waits for an answer here.
    pub fn waiting_request(&self, id: &str) -> Result<String, Error> {
        let waiting = self
            .transfers
            .iter()
            .any(|t| t.id == id && t.is_incoming() && t.state() == TransferState::Waiting);
        if waiting {
            self.engine_id(id).map(str::to_owned)
        } else {
            Err(Error::NotFound(format!("No request {id} is waiting.")))
        }
    }

    /// The router fallback is a new session with a new comparison code.
    pub fn outgoing_prompt(&mut self, engine_id: &str, code: Option<String>) {
        if let Some(transfer) = self.by_engine_id(engine_id)
            && !transfer.is_incoming()
            && transfer.done == 0
        {
            transfer.state = TransferState::Waiting.as_str().into();
            transfer.hint = None;
            transfer.code = code;
        }
    }

    pub fn start(&mut self, id: &str) {
        if let Some(t) = self.transfers.iter_mut().find(|t| t.id == id) {
            t.state = TransferState::Transferring.as_str().into();
            t.expires = None;
        }
    }

    /// Requests that nobody answered in time.
    pub fn overdue(&self, now: u64) -> Vec<String> {
        self.pending(|t| t.expires.is_some_and(|at| now >= at))
    }

    /// Every request that still waits for an answer here.
    pub fn unanswered(&self) -> Vec<String> {
        self.pending(|t| t.expires.is_some())
    }

    fn pending(&self, wanted: impl Fn(&Transfer) -> bool) -> Vec<String> {
        self.transfers
            .iter()
            .filter(|t| t.state() == TransferState::Waiting && wanted(t))
            .map(|t| t.id.clone())
            .collect()
    }

    /// Ends a running transfer and returns it. Ending it twice does nothing.
    pub fn finish(
        &mut self,
        id: &str,
        state: TransferState,
        paths: Vec<String>,
    ) -> Option<Transfer> {
        self.engine_ids.remove(id)?;
        let transfer = self.transfers.iter_mut().find(|t| t.id == id)?;
        transfer.state = state.as_str().into();
        transfer.expires = None;
        transfer.hint = message(transfer, state);
        if state == TransferState::Completed {
            if transfer.protocol == AIRDROP && transfer.is_incoming() {
                // Older senders omit sizes from the prompt.
                transfer.size = transfer.done;
            }
            transfer.done = transfer.size;
            if transfer.is_incoming() {
                transfer.paths = Some(paths);
            }
        }
        let finished = transfer.clone();

        let mut extra = self
            .transfers
            .iter()
            .filter(|t| t.state().is_over())
            .count()
            .saturating_sub(FINISHED_LIMIT);
        self.transfers.retain(|t| {
            let drop = extra > 0 && t.state().is_over();
            extra -= usize::from(drop);
            !drop
        });
        Some(finished)
    }
}

/// What to tell the user about a transfer that ended, if its state is not enough.
fn message(transfer: &Transfer, state: TransferState) -> Option<String> {
    let device = &transfer.device;
    let text = match (state, transfer.is_incoming()) {
        (TransferState::Declined, false) => format!("{device} declined the transfer."),
        (TransferState::Expired, _) => "Nobody answered in time, so it was declined.".into(),
        (TransferState::Failed, _) if transfer.protocol == AIRDROP => format!(
            "AirDrop with {device} failed. Keep both devices nearby and set AirDrop to Everyone for 10 Minutes."
        ),
        (TransferState::Failed, _) => format!(
            "The connection to {device} was lost. Keep both devices on the same Wi-Fi and try again."
        ),
        _ => return None,
    };
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_that_cannot_be_reached_takes_no_files() {
        let mut state = State::new(Config::default(), "Desk".into());
        state.devices.push(Device {
            id: "phone".into(),
            protocol: QUICK_SHARE.into(),
            problem: Some("Join the same Wi-Fi.".into()),
            ..Default::default()
        });
        let refused = state.send("phone", vec!["a.jpg".into()], 1);
        assert!(matches!(refused, Err(Error::Unavailable(why)) if why == "Join the same Wi-Fi."));
        assert!(state.transfers.is_empty());
    }

    #[test]
    fn a_phone_on_both_protocols_is_offered_on_quick_share() {
        let mut state = State::new(Config::default(), "Desk".into());
        let device = |id: &str, name: &str, protocol: &str| Device {
            id: id.into(),
            name: name.into(),
            protocol: protocol.into(),
            ..Default::default()
        };
        state.devices = vec![
            device("airdrop:[fe80::1%6]:43361", "Galaxy", AIRDROP),
            device("airdrop:[fe80::2%6]:8770", "Galaxy", AIRDROP),
            device("airdrop:[fe80::3%6]:43361", "Pixel", AIRDROP),
            device("10.0.0.2:5000", "Galaxy", QUICK_SHARE),
        ];
        let ids = |s: &State| s.offered().into_iter().map(|d| d.id).collect::<Vec<_>>();
        // An Apple device of the same name is another device.
        assert_eq!(
            ids(&state),
            [
                "airdrop:[fe80::2%6]:8770",
                "airdrop:[fe80::3%6]:43361",
                "10.0.0.2:5000"
            ]
        );
        // One that Quick Share cannot reach stays available on AirDrop.
        state.devices[3].problem = Some("Join the same Wi-Fi.".into());
        assert_eq!(ids(&state).len(), 4);
    }

    const NOW: u64 = 1000;

    fn visible() -> State {
        let mut state = State::new(Config::default(), "Desk".into());
        state.visibility.set(600, NOW).unwrap();
        state
    }

    fn request(engine_id: &str, device: &str) -> Request {
        Request {
            protocol: QUICK_SHARE,
            engine_id: engine_id.into(),
            device: device.into(),
            files: vec!["a.jpg".into()],
            size: 10,
            code: Some("1234".into()),
        }
    }

    fn phone(state: &mut State) {
        state.devices.push(Device {
            id: "10.0.0.2:5000".into(),
            name: "Galaxy".into(),
            kind: "phone".into(),
            protocol: QUICK_SHARE.into(),
            ..Default::default()
        });
    }

    #[test]
    fn a_hidden_computer_takes_no_requests() {
        let mut state = State::new(Config::default(), "Desk".into());
        assert!(state.request(request("x", "Galaxy"), NOW).is_err());
        assert!(state.transfers.is_empty());
    }

    #[test]
    fn visibility_and_pending_requests_are_separate_per_protocol() {
        let mut state = visible();
        let offer = || Request {
            protocol: AIRDROP,
            code: None,
            ..request("airdrop:in:1", "Phone")
        };
        assert!(state.request(offer(), NOW).is_err());
        let quick = state.request(request("wifi", "Phone"), NOW).unwrap();
        state.airdrop_visibility.set(10, NOW).unwrap();
        let air = state.request(offer(), NOW).unwrap();
        assert_eq!(air.protocol, AIRDROP);
        assert_eq!(state.active(AIRDROP), [air.id]);
        assert_eq!(state.active(QUICK_SHARE), [quick.id]);
        assert!(state.airdrop_visibility.expire(NOW + 10));
        assert!(state.visibility.is_visible());
    }

    #[test]
    fn a_second_prompt_restores_the_comparison_code() {
        let mut state = visible();
        let t = state.add(
            "peer".into(),
            Transfer {
                direction: "outgoing".into(),
                protocol: QUICK_SHARE.into(),
                ..Default::default()
            },
        );
        state.start(&t.id);
        state.by_engine_id("peer").unwrap().hint = Some("Joining phone hotspot…".into());
        state.outgoing_prompt("peer", Some("1234".into()));
        let new = state.by_engine_id("peer").unwrap();
        assert_eq!(new.state(), TransferState::Waiting);
        assert_eq!(new.hint, None);
        assert_eq!(new.code.as_deref(), Some("1234"));
    }

    #[test]
    fn outgoing_transfer_uses_the_selected_protocol() {
        let mut state = visible();
        state.devices.push(Device {
            id: "airdrop:peer".into(),
            name: "Phone".into(),
            kind: "phone".into(),
            protocol: AIRDROP.into(),
            ..Default::default()
        });
        let transfer = state
            .send("airdrop:peer", vec!["photo.jpg".into()], 10)
            .unwrap();
        assert_eq!(transfer.protocol, AIRDROP);
        assert!(state.active(QUICK_SHARE).is_empty());
    }

    #[test]
    fn one_request_per_sender_and_five_in_total() {
        let mut state = visible();
        for n in 0..PENDING_LIMIT {
            let sender = format!("Phone {n}");
            assert!(state.request(request(&sender, &sender), NOW).is_ok());
        }
        assert!(state.request(request("again", "Phone 0"), NOW).is_err());
        assert!(state.request(request("sixth", "Phone 5"), NOW).is_err());

        state.finish("1", TransferState::Declined, vec![]);
        assert!(state.request(request("again", "Phone 0"), NOW).is_ok());
    }

    #[test]
    fn requests_run_out_but_accepted_transfers_do_not() {
        let mut state = visible();
        let first = state.request(request("x", "Galaxy"), NOW).unwrap();
        let second = state.request(request("y", "Pixel"), NOW).unwrap();
        state.start(&second.id);
        assert!(state.overdue(NOW + ANSWER_SECONDS - 1).is_empty());
        assert_eq!(state.overdue(NOW + ANSWER_SECONDS), [first.id.as_str()]);
        assert!(state.waiting_request(&first.id).is_ok());
        assert!(state.waiting_request(&second.id).is_err());
    }

    #[test]
    fn a_reused_engine_id_gets_a_new_transfer_id() {
        let mut state = visible();
        let first = state.request(request("ble", "Galaxy"), NOW).unwrap();
        assert!(
            state
                .finish(&first.id, TransferState::Completed, vec![])
                .is_some()
        );
        let second = state.request(request("ble", "Galaxy"), NOW).unwrap();
        assert_ne!(first.id, second.id);
        assert_eq!(state.by_engine_id("ble").unwrap().id, second.id);
    }

    #[test]
    fn a_transfer_ends_once() {
        let mut state = visible();
        let t = state.request(request("x", "Galaxy"), NOW).unwrap();
        assert!(
            state
                .finish(&t.id, TransferState::Cancelled, vec![])
                .is_some()
        );
        assert!(state.finish(&t.id, TransferState::Failed, vec![]).is_none());
        assert_eq!(state.transfers[0].state(), TransferState::Cancelled);
    }

    #[test]
    fn a_device_takes_one_transfer_at_a_time() {
        let mut state = visible();
        let files = || vec!["a.jpg".into()];
        assert!(matches!(
            state.send("10.0.0.2:5000", files(), 1),
            Err(Error::NotFound(_))
        ));
        phone(&mut state);
        let t = state.send("10.0.0.2:5000", files(), 1).unwrap();
        assert!(matches!(
            state.send("10.0.0.2:5000", files(), 1),
            Err(Error::Busy(_))
        ));
        state.finish(&t.id, TransferState::Completed, vec![]);
        assert!(state.send("10.0.0.2:5000", files(), 1).is_ok());
    }

    #[test]
    fn only_old_finished_transfers_are_forgotten() {
        let mut state = visible();
        phone(&mut state);
        let running = state
            .send("10.0.0.2:5000", vec!["a.jpg".into()], 1)
            .unwrap();
        for _ in 0..FINISHED_LIMIT + 5 {
            let t = state.request(request("x", "Pixel"), NOW).unwrap();
            state.finish(&t.id, TransferState::Completed, vec![]);
        }
        assert_eq!(state.transfers.len(), FINISHED_LIMIT + 1);
        assert_eq!(state.transfers[0].id, running.id);
    }
}
