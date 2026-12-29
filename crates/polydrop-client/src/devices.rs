//! The list of nearby devices, and what to say about it.

use polydrop_dbus::{AIRDROP, Device, QUICK_SHARE};

use crate::{Snapshot, now};

pub const SHOW_SECONDS: u32 = 10 * 60;

pub fn time_left(seconds: u64) -> String {
    match seconds.div_ceil(60) {
        0 | 1 => "less than a minute".into(),
        minutes => format!("{minutes} minutes"),
    }
}

/// What to show while no device is listed: a title and how to get one.
pub fn empty_hint(quick_share: bool, airdrop: bool) -> (&'static str, &'static str) {
    match (quick_share, airdrop) {
        (true, false) => (
            "Looking for devices…",
            "On your phone, open Quick Share and set visibility to Everyone. \
             Use the same Wi-Fi network on both devices.",
        ),
        (true, true) => (
            "Looking for devices…",
            "Android: open Quick Share, set visibility to Everyone and use the same Wi-Fi. \
             Apple: start AirDrop above and set the device to Everyone for 10 Minutes.",
        ),
        (false, true) => (
            "No devices yet",
            "Start AirDrop above, then set the other device to Everyone for 10 Minutes.",
        ),
        (false, false) => (
            "Sharing is off",
            "Turn on Quick Share or AirDrop in Settings.",
        ),
    }
}

/// The listed devices, with the entries of one device put together: one entry,
/// or its Quick Share entry and then its AirDrop entry.
///
/// Only the name tells that two entries are one device. When more than one
/// device could be meant, every entry stays on its own.
pub fn by_device(devices: &[Device]) -> Vec<Vec<&Device>> {
    let only = |name: &str, protocol: &str| {
        let mut found = devices
            .iter()
            .filter(|d| d.name == name && d.protocol == protocol);
        found.next().filter(|_| found.next().is_none())
    };
    let mut cards: Vec<Vec<&Device>> = Vec::new();
    for device in devices {
        if cards.iter().flatten().any(|d| d.id == device.id) {
            continue;
        }
        let both = (only(&device.name, QUICK_SHARE), only(&device.name, AIRDROP));
        cards.push(match both {
            (Some(quick_share), Some(airdrop)) if !device.name.is_empty() => {
                vec![quick_share, airdrop]
            }
            _ => vec![device],
        });
    }
    cards
}

/// The entry to send with: the user's choice, or else the first that works.
pub fn selected<'a>(entries: &[&'a Device], choice: Option<&String>) -> &'a Device {
    entries
        .iter()
        .find(|d| choice == Some(&d.protocol))
        .or_else(|| entries.iter().find(|d| d.problem.is_none()))
        .unwrap_or(&entries[0])
}

/// A switch that makes this computer visible, and the line below its title.
#[derive(Debug, PartialEq, Eq)]
pub struct Visibility {
    pub on: bool,
    /// Whether the user can change it now.
    pub ready: bool,
    pub detail: String,
}

impl Visibility {
    pub fn quick_share(state: &Snapshot) -> Self {
        Self::quick_share_at(state, now())
    }

    pub fn airdrop(state: &Snapshot) -> Self {
        Self::airdrop_at(state, now())
    }

    fn quick_share_at(state: &Snapshot, now: u64) -> Self {
        let left = state.visible_until.saturating_sub(now);
        Self {
            on: left > 0,
            ready: true,
            detail: if left > 0 {
                format!(
                    "Nearby phones can find this computer for {}.",
                    time_left(left)
                )
            } else {
                "Turn on for 10 minutes to receive files.".into()
            },
        }
    }

    fn airdrop_at(state: &Snapshot, now: u64) -> Self {
        let left = state.airdrop_until.saturating_sub(now);
        let (on, ready, detail) = match state.airdrop_status.as_str() {
            "starting" => (true, true, "Starting the radio…".into()),
            "stopping" => (false, false, "Stopping the radio…".into()),
            "" if left > 0 => (
                true,
                true,
                format!(
                    "Visible for {}. Set the other device to Everyone for 10 Minutes. \
                     The search ends after 2 minutes or a transfer. Turn AirDrop off and on \
                     to search again.",
                    time_left(left)
                ),
            ),
            "" => (
                false,
                true,
                "Turn on for 10 minutes to be seen by everyone nearby and find Apple devices."
                    .into(),
            ),
            problem => (false, true, problem.to_owned()),
        };
        Self { on, ready, detail }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_is_rounded_up() {
        assert_eq!(time_left(600), "10 minutes");
        assert_eq!(time_left(541), "10 minutes");
        assert_eq!(time_left(61), "2 minutes");
        assert_eq!(time_left(5), "less than a minute");
    }

    fn device(id: &str, name: &str, protocol: &str) -> Device {
        Device {
            id: id.into(),
            name: name.into(),
            protocol: protocol.into(),
            ..Device::default()
        }
    }

    fn ids(devices: &[Device]) -> Vec<Vec<&str>> {
        by_device(devices)
            .iter()
            .map(|entries| entries.iter().map(|d| d.id.as_str()).collect())
            .collect()
    }

    #[test]
    fn a_device_on_both_protocols_is_one_card() {
        let devices = [
            device("a", "Galaxy", AIRDROP),
            device("b", "MacBook", AIRDROP),
            device("q", "Galaxy", QUICK_SHARE),
        ];
        assert_eq!(ids(&devices), [vec!["q", "a"], vec!["b"]]);
    }

    #[test]
    fn entries_that_could_be_different_devices_stay_apart() {
        let mut devices = vec![
            device("1", "Galaxy", QUICK_SHARE),
            device("2", "Galaxy", QUICK_SHARE),
        ];
        assert_eq!(ids(&devices), [["1"], ["2"]]);
        devices.push(device("3", "Galaxy", AIRDROP));
        assert_eq!(ids(&devices), [["1"], ["2"], ["3"]]);
        let nameless = [device("1", "", QUICK_SHARE), device("2", "", AIRDROP)];
        assert_eq!(ids(&nameless), [["1"], ["2"]]);
    }

    #[test]
    fn the_choice_wins_and_otherwise_the_first_that_works() {
        let mut quick_share = device("q", "Galaxy", QUICK_SHARE);
        let airdrop = device("a", "Galaxy", AIRDROP);
        assert_eq!(selected(&[&quick_share, &airdrop], None).id, "q");
        quick_share.problem = Some("Out of reach".into());
        let both = [&quick_share, &airdrop];
        assert_eq!(selected(&both, None).id, "a");
        assert_eq!(selected(&both, Some(&QUICK_SHARE.to_owned())).id, "q");
        // The chosen protocol is gone.
        assert_eq!(selected(&[&quick_share], Some(&AIRDROP.to_owned())).id, "q");
    }

    #[test]
    fn airdrop_can_be_cancelled_while_it_starts_but_not_while_it_stops() {
        let mut state = Snapshot::default();
        let look = |state: &Snapshot| {
            let v = Visibility::airdrop_at(state, 100);
            (v.on, v.ready)
        };
        assert_eq!(look(&state), (false, true));
        state.airdrop_status = "starting".into();
        assert_eq!(look(&state), (true, true));
        state.airdrop_status = "stopping".into();
        assert_eq!(look(&state), (false, false));
        state.airdrop_status = "The radio is busy.".into();
        assert_eq!(look(&state), (false, true));
        assert_eq!(
            Visibility::airdrop_at(&state, 100).detail,
            "The radio is busy."
        );
        state.airdrop_status.clear();
        state.airdrop_until = 160;
        assert_eq!(look(&state), (true, true));
    }
}
