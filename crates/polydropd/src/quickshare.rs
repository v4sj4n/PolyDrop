//! Runs the Quick Share engine and turns its messages into [`Event`]s.

use std::path::Path;

use anyhow::{Context, Result};
use polydrop_dbus::{Device, QUICK_SHARE, TransferState};
use rqs_lib::channel::{
    ChannelAction, ChannelDirection, ChannelMessage, ProgressGate, SendRoute, TransferType,
    subscribe_progress,
};
use rqs_lib::{
    DeviceType, EndpointInfo, OutboundPayload, RQS, SendInfo, State as EngineState, Visibility,
};
use tokio::sync::{broadcast, mpsc};
use tracing::warn;

use crate::config::Config;
use crate::state::Request;

/// Transfers are named by the engine's own ID here.
pub enum Event {
    DeviceFound(Device),
    DeviceGone(String),
    Requested(Request),
    /// Text or a link, which phase 1 does not take.
    TextOffered(String),
    /// The code to compare is known while the other person decides.
    Code(String, Option<String>),
    Started(String, Option<SendRoute>),
    Progress(String, u64),
    Ended(String, TransferState, Vec<String>),
}

pub struct QuickShare {
    engine: RQS,
    outgoing: mpsc::Sender<SendInfo>,
    found: broadcast::Sender<EndpointInfo>,
}

impl QuickShare {
    /// Starts hidden.
    pub async fn start(config: &Config) -> Result<(Self, mpsc::Receiver<Event>)> {
        let mut engine = RQS::new(
            Visibility::Invisible,
            Some(config.port.into()),
            Some(config.download_dir()),
        );
        // This scan can disturb Bluetooth mice and keyboards.
        engine.set_nearby_alerts(false);
        engine.set_device_name(config.device_name.clone());
        rqs_lib::set_allow_unencrypted_hotspot(config.allow_unencrypted_hotspot);

        let messages = engine.message_sender.subscribe();
        let (outgoing, _) = engine.run().await.with_context(|| {
            format!(
                "Quick Share cannot use port {}. Another program may be using it",
                config.port
            )
        })?;

        let (events, receiver) = mpsc::channel(64);
        let (found, devices) = broadcast::channel(64);
        tokio::spawn(forward_messages(messages, events.clone()));
        tokio::spawn(forward_devices(devices, events));
        let quick_share = Self {
            engine,
            outgoing,
            found,
        };
        Ok((quick_share, receiver))
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.engine.change_visibility(if visible {
            Visibility::Visible
        } else {
            Visibility::Invisible
        });
    }

    pub fn set_discovery(&mut self, on: bool) -> Result<()> {
        self.engine.stop_discovery();
        if on {
            self.engine.discovery(self.found.clone())?;
        }
        Ok(())
    }

    pub fn set_device_name(&self, name: Option<String>) {
        self.engine.set_device_name(name);
    }

    pub fn set_download_dir(&self, path: &Path) {
        self.engine.set_download_path(Some(path.to_owned()));
    }

    pub fn set_allow_unencrypted_hotspot(&self, allow: bool) {
        rqs_lib::set_allow_unencrypted_hotspot(allow);
    }

    pub async fn send(&self, device_id: &str, device: &str, paths: Vec<String>) -> Result<()> {
        let info = SendInfo {
            id: device_id.to_owned(),
            name: device.to_owned(),
            addr: engine_address(device_id),
            ob: OutboundPayload::Files(paths),
        };
        self.outgoing
            .send(info)
            .await
            .context("The Quick Share engine has stopped")
    }

    pub fn accept(&self, engine_id: &str) {
        self.act(engine_id, ChannelAction::AcceptTransfer);
    }

    pub fn reject(&self, engine_id: &str) {
        self.act(engine_id, ChannelAction::RejectTransfer);
    }

    pub fn cancel(&self, engine_id: &str) {
        self.act(engine_id, ChannelAction::CancelTransfer);
    }

    fn act(&self, engine_id: &str, action: ChannelAction) {
        let message = ChannelMessage {
            id: engine_id.to_owned(),
            direction: ChannelDirection::FrontToLib,
            action: Some(action),
            ..Default::default()
        };
        if self.engine.message_sender.send(message).is_err() {
            warn!("The Quick Share engine is not listening");
        }
    }

    pub async fn stop(&mut self) {
        self.engine.stop().await;
    }
}

async fn forward_devices(
    mut devices: broadcast::Receiver<EndpointInfo>,
    events: mpsc::Sender<Event>,
) {
    loop {
        let event = match devices.recv().await {
            Ok(device) => {
                let direct = found_over_bluetooth(&device)
                    && rqs_lib::reachable_over_bluetooth(&device.id).await;
                device_event(device, direct)
            }
            Err(broadcast::error::RecvError::Lagged(n)) => {
                warn!("Missed {n} device updates");
                continue;
            }
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if let Some(event) = event
            && events.send(event).await.is_err()
        {
            return;
        }
    }
}

/// The network may also keep devices apart, so this does not blame the phone.
const BLUETOOTH_ONLY: &str = "Found over Bluetooth, but not answering on Wi-Fi yet. Still trying.";

/// The engine names devices on the network by address and port, and the others
/// by their Bluetooth address.
fn engine_address(device_id: &str) -> String {
    match device_id.parse::<std::net::SocketAddr>() {
        Ok(_) => device_id.to_owned(),
        Err(_) => format!("ble:{device_id}"),
    }
}

fn found_over_bluetooth(device: &EndpointInfo) -> bool {
    device.ip.as_deref() == Some("ble")
}

/// `direct`: the device needs no shared network, because this computer can join
/// its hotspot.
fn device_event(device: EndpointInfo, direct: bool) -> Option<Event> {
    // The engine reports a device that has gone by leaving out its name.
    let over_bluetooth = found_over_bluetooth(&device);
    let Some(name) = device.name else {
        return Some(Event::DeviceGone(device.id));
    };
    // Say why a phone cannot be sent to instead of hiding it.
    let problem = (over_bluetooth && !direct).then(|| BLUETOOTH_ONLY.to_owned());
    let kind = match device.rtype {
        Some(DeviceType::Phone) => "phone",
        Some(DeviceType::Tablet) => "tablet",
        Some(DeviceType::Laptop) => "laptop",
        _ => "unknown",
    };
    Some(Event::DeviceFound(Device {
        id: device.id,
        name,
        kind: kind.into(),
        protocol: QUICK_SHARE.into(),
        problem,
    }))
}

async fn forward_messages(
    mut messages: broadcast::Receiver<ChannelMessage>,
    events: mpsc::Sender<Event>,
) {
    let mut progress = subscribe_progress();
    let mut gate = ProgressGate::default();
    loop {
        tokio::select! {
            message = messages.recv() => {
                let message = match message {
                    Ok(message) => message,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        warn!("Missed {n} engine messages");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                gate.saw_state(&message);
                if let Some(event) = message_event(message)
                    && events.send(event).await.is_err()
                {
                    return;
                }
            }
            Ok(()) = progress.changed() => {
                let fresh = gate.fresh(&progress.borrow_and_update());
                for message in fresh {
                    let done = message.meta.map_or(0, |m| m.ack_bytes);
                    // Only the newest progress matters, so a full queue is fine.
                    let _ = events.try_send(Event::Progress(message.id, done));
                }
            }
        }
    }
}

fn message_event(message: ChannelMessage) -> Option<Event> {
    if message.direction != ChannelDirection::LibToFront {
        return None;
    }
    let id = message.id;
    let meta = message.meta.unwrap_or_default();
    let ended = |state| Some(Event::Ended(id.clone(), state, Vec::new()));

    match message.state? {
        EngineState::WaitingForUserConsent => Some(match meta.files {
            Some(files) if meta.text_type.is_none() => Event::Requested(Request {
                protocol: QUICK_SHARE,
                engine_id: id,
                device: meta
                    .source
                    .map_or_else(|| "Unknown device".into(), |s| s.name),
                files,
                size: meta.total_bytes,
                code: meta.pin_code,
            }),
            _ => Event::TextOffered(id),
        }),
        EngineState::SentIntroduction => Some(Event::Code(id, meta.pin_code)),
        EngineState::SendingFiles => Some(Event::Started(id, message.route)),
        EngineState::Finished => {
            let paths = match (message.rtype, meta.destination, meta.files) {
                (Some(TransferType::Inbound), Some(folder), Some(files)) => files
                    .iter()
                    .map(|f| Path::new(&folder).join(f).to_string_lossy().into_owned())
                    .collect(),
                _ => Vec::new(),
            };
            Some(Event::Ended(id, TransferState::Completed, paths))
        }
        EngineState::Rejected => ended(TransferState::Declined),
        EngineState::Cancelled => ended(TransferState::Cancelled),
        EngineState::Disconnected => ended(TransferState::Failed),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_actual_route_changes_after_acceptance() {
        for route in [
            SendRoute::JoiningHotspot,
            SendRoute::WifiOnlyHotspot,
            SendRoute::EncryptedHotspot,
            SendRoute::Lan,
        ] {
            let event = message_event(ChannelMessage {
                direction: ChannelDirection::LibToFront,
                state: Some(EngineState::SendingFiles),
                route: Some(route),
                ..Default::default()
            });
            assert!(matches!(event,Some(Event::Started(_,Some(r))) if r == route));
        }
    }

    fn found(ip: &str) -> EndpointInfo {
        EndpointInfo {
            id: "10.0.0.2:5000".into(),
            name: Some("Galaxy".into()),
            ip: Some(ip.into()),
            port: Some("5000".into()),
            rtype: Some(DeviceType::Phone),
            ..Default::default()
        }
    }

    #[test]
    fn bluetooth_only_phones_say_what_to_do() {
        assert!(matches!(
            device_event(found("ble"), false),
            Some(Event::DeviceFound(d)) if d.problem.as_deref() == Some(BLUETOOTH_ONLY)
        ));
        assert!(matches!(
            device_event(found("ble"), true),
            Some(Event::DeviceFound(d)) if d.problem.is_none()
        ));
        assert!(matches!(
            device_event(found("10.0.0.2"), false),
            Some(Event::DeviceFound(d)) if d.kind == "phone" && d.problem.is_none()
        ));
    }

    #[test]
    fn a_bluetooth_address_is_marked_as_one() {
        assert_eq!(engine_address("10.0.0.2:5000"), "10.0.0.2:5000");
        assert_eq!(engine_address("16:57:DC:A0:5E:40"), "ble:16:57:DC:A0:5E:40");
    }

    #[test]
    fn a_device_without_a_name_has_gone() {
        let gone = EndpointInfo {
            name: None,
            ..found("10.0.0.2")
        };
        assert!(matches!(
            device_event(gone, false),
            Some(Event::DeviceGone(_))
        ));
    }

    #[test]
    fn a_request_without_files_is_text() {
        let message = ChannelMessage {
            id: "x".into(),
            direction: ChannelDirection::LibToFront,
            state: Some(EngineState::WaitingForUserConsent),
            meta: Some(Default::default()),
            ..Default::default()
        };
        assert!(matches!(
            message_event(message),
            Some(Event::TextOffered(_))
        ));
    }
}
