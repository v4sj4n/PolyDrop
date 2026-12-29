//! Turns the service's state into what the QML pages show.

use std::collections::HashMap;

use polydrop_client::{
    Platform, Snapshot, Visibility, by_device, comparison_code, empty_hint, selected, status,
};
use polydrop_dbus::{Device, Transfer, TransferState, protocol_name};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Model {
    pub state: Snapshot,
    /// Bytes per second of the running transfers, by transfer ID.
    pub speeds: HashMap<String, u64>,
    /// How to send to a device that is listed for both protocols, by its name.
    pub protocols: HashMap<String, String>,
    /// Why the service cannot be reached, which hides everything else.
    pub offline: Option<String>,
}

impl Model {
    pub fn view(&self) -> Value {
        let state = &self.state;
        // The newest comes first.
        let (over, active): (Vec<&Transfer>, Vec<_>) = state
            .transfers
            .iter()
            .rev()
            .partition(|t| t.state().is_over());
        let transfers = |list: Vec<&Transfer>| -> Vec<Value> {
            list.into_iter()
                .map(|t| transfer(t, self.speeds.get(&t.id).copied()))
                .collect()
        };
        let (title, text) = empty_hint(state.quick_share_enabled, state.airdrop_enabled);
        json!({
            "offline": self.offline,
            "name": state.device_name,
            "folder": state.download_dir,
            "quickShare": switch(state.quick_share_enabled, Visibility::quick_share(state)),
            "airdrop": switch(state.airdrop_enabled, Visibility::airdrop(state)),
            "airdropProblem": state.airdrop_problem,
            "hotspot": state.allow_unencrypted_hotspot,
            "history": state.history_enabled,
            "devices": by_device(&state.devices)
                .iter()
                .map(|entries| self.device(entries))
                .collect::<Vec<_>>(),
            "emptyTitle": title,
            "emptyText": text,
            "active": transfers(active),
            "recent": transfers(over),
        })
    }

    fn device(&self, entries: &[&Device]) -> Value {
        let device = selected(entries, self.protocols.get(&entries[0].name));
        // Not every protocol tells what kind of device it is.
        let known = entries.iter().find(|d| d.kind != "unknown");
        let several = entries.len() > 1;
        json!({
            "id": entries[0].id,
            "target": device.id,
            "name": device.name,
            "icon": icon(Platform::of(known.unwrap_or(&device))),
            "detail": match &device.problem {
                Some(problem) => problem,
                None if several => "Drop files here",
                None => protocol_name(&device.protocol),
            },
            "ready": device.problem.is_none(),
            "protocols": entries.iter().map(|d| protocol_name(&d.protocol)).collect::<Vec<_>>(),
            "protocol": entries.iter().position(|d| d.id == device.id),
        })
    }

    /// Remembers how to send to the device whose first entry is `id`.
    pub fn choose_protocol(&mut self, id: &str, at: usize) {
        let choice = by_device(&self.state.devices)
            .into_iter()
            .find(|entries| entries[0].id == id)
            .and_then(|entries| {
                let entry = entries.get(at)?;
                Some((entry.name.clone(), entry.protocol.clone()))
            });
        self.protocols.extend(choice);
    }
}

fn switch(enabled: bool, now: Visibility) -> Value {
    json!({ "enabled": enabled, "on": now.on, "ready": now.ready, "detail": now.detail })
}

/// A drawing of our own, or an icon of the desktop's theme.
fn icon(platform: Platform) -> &'static str {
    match platform {
        Platform::Android => "qrc:/devices/android.svg",
        Platform::IPhone => "qrc:/devices/iphone.svg",
        Platform::IPad => "qrc:/devices/ipad.svg",
        Platform::Windows => "qrc:/devices/windows.svg",
        Platform::MacOs => "qrc:/devices/macos.svg",
        Platform::Linux => "qrc:/devices/linux.svg",
        Platform::Other => "computer-symbolic",
    }
}

fn transfer(t: &Transfer, speed: Option<u64>) -> Value {
    let state = t.state();
    json!({
        "id": t.id,
        "title": t.title(),
        "files": t.files.join("\n"),
        "protocol": protocol_name(&t.protocol),
        "status": status(t, speed),
        "code": comparison_code(t).unwrap_or_default(),
        "asks": state == TransferState::Waiting && t.is_incoming(),
        "over": state.is_over(),
        "running": state == TransferState::Transferring,
        "progress": (t.done as f64 / t.size.max(1) as f64).min(1.),
        "icon": match state {
            TransferState::Failed => "data-warning",
            TransferState::Completed => "emblem-ok-symbolic",
            TransferState::Cancelled | TransferState::Declined | TransferState::Expired => {
                "dialog-cancel"
            }
            _ if t.is_incoming() => "download",
            _ => "document-send",
        },
    })
}

#[cfg(test)]
mod tests {
    use polydrop_dbus::{AIRDROP, QUICK_SHARE};

    use super::*;

    fn device(id: &str, protocol: &str) -> Device {
        Device {
            id: id.into(),
            name: "Galaxy".into(),
            kind: "phone".into(),
            protocol: protocol.into(),
            problem: None,
        }
    }

    #[test]
    fn a_device_is_sent_to_with_the_chosen_protocol() {
        let mut model = Model::default();
        model.state.devices = vec![device("q", QUICK_SHARE), device("a", AIRDROP)];
        let view = model.view();
        assert_eq!(view["devices"].as_array().unwrap().len(), 1);
        assert_eq!(view["devices"][0]["target"], "q");
        model.choose_protocol("q", 1);
        let view = model.view();
        // The row keeps its ID, so the list does not rebuild it.
        assert_eq!(view["devices"][0]["id"], "q");
        assert_eq!(view["devices"][0]["target"], "a");
        assert_eq!(view["devices"][0]["protocol"], 1);
        model.choose_protocol("gone", 0);
        model.choose_protocol("q", 9);
        assert_eq!(model.view()["devices"][0]["target"], "a");
    }

    #[test]
    fn finished_transfers_move_to_the_recent_ones() {
        let mut model = Model::default();
        for (id, state) in [("1", "completed"), ("2", "waiting"), ("3", "failed")] {
            model.state.transfers.push(Transfer {
                id: id.into(),
                state: state.into(),
                direction: "incoming".into(),
                ..Default::default()
            });
        }
        let view = model.view();
        assert_eq!(view["active"][0]["id"], "2");
        assert_eq!(view["active"][0]["asks"], true);
        assert_eq!(view["recent"][0]["id"], "3");
        assert_eq!(view["recent"][1]["id"], "1");
    }
}
