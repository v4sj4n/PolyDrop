//! The D-Bus interface between `polydropd` and its clients.
//!
//! The interface is private until milestone 9 and may change without notice.
//! `docs/designs/project-polydrop.md` describes it.

use zbus::{DBusError, DeserializeDict, OwnedVariant, SerializeDict, Type, Variant, proxy};

pub const SERVICE: &str = "io.github.v4sj4n.PolyDrop";
pub const PATH: &str = "/io/github/v4sj4n/PolyDrop";

pub const QUICK_SHARE: &str = "quickshare";
pub const AIRDROP: &str = "airdrop";

/// The name to show a person. An unknown protocol is shown as it came.
pub fn protocol_name(protocol: &str) -> &str {
    match protocol {
        QUICK_SHARE => "Quick Share",
        AIRDROP => "AirDrop",
        other => other,
    }
}

/// `SetVisibility` seconds that mean "until the screen locks".
pub const UNTIL_LOCK: u32 = u32::MAX;

/// A nearby device. Its ID is valid only while it is listed.
#[derive(
    Clone, Debug, Default, PartialEq, SerializeDict, DeserializeDict, Type, Variant, OwnedVariant,
)]
#[zbus(signature = "dict")]
pub struct Device {
    pub id: String,
    pub name: String,
    /// `phone`, `tablet`, `laptop` or `unknown`.
    #[zbus(rename = "type")]
    pub kind: String,
    pub protocol: String,
    /// Why files cannot be sent to it now, and what to do. Left out when they can.
    pub problem: Option<String>,
}

/// One transfer. Values that are not known are left out on the bus.
#[derive(
    Clone, Debug, Default, PartialEq, SerializeDict, DeserializeDict, Type, Variant, OwnedVariant,
)]
#[zbus(signature = "dict")]
pub struct Transfer {
    pub id: String,
    /// `incoming` or `outgoing`.
    pub direction: String,
    /// The name of the other device.
    pub device: String,
    pub protocol: String,
    pub files: Vec<String>,
    pub size: u64,
    pub done: u64,
    /// See [`TransferState`].
    pub state: String,
    /// The 4-digit code that both devices show.
    pub code: Option<String>,
    /// When an unanswered request is declined, in seconds since 1970.
    pub expires: Option<u64>,
    /// Where received files were saved.
    pub paths: Option<Vec<String>>,
    /// A plain sentence for the user, such as why a transfer failed.
    pub hint: Option<String>,
}

impl Transfer {
    pub fn is_incoming(&self) -> bool {
        self.direction == "incoming"
    }

    /// An unknown state counts as failed, so a client never waits for it.
    pub fn state(&self) -> TransferState {
        TransferState::parse(&self.state).unwrap_or(TransferState::Failed)
    }

    /// "holiday.jpg" or "holiday.jpg and 3 more".
    pub fn title(&self) -> String {
        match self.files.as_slice() {
            [] => "Unknown file".into(),
            [one] => one.clone(),
            [first, rest @ ..] => format!("{first} and {} more", rest.len()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferState {
    Waiting,
    Transferring,
    Completed,
    Declined,
    Expired,
    Cancelled,
    Failed,
}

impl TransferState {
    const ALL: [(Self, &str); 7] = [
        (Self::Waiting, "waiting"),
        (Self::Transferring, "transferring"),
        (Self::Completed, "completed"),
        (Self::Declined, "declined"),
        (Self::Expired, "expired"),
        (Self::Cancelled, "cancelled"),
        (Self::Failed, "failed"),
    ];

    pub fn as_str(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(state, _)| *state == self)
            .map_or("failed", |(_, name)| name)
    }

    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, n)| *n == name)
            .map(|(state, _)| *state)
    }

    pub fn is_over(self) -> bool {
        !matches!(self, Self::Waiting | Self::Transferring)
    }
}

/// What one protocol can do on this computer.
#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type, Variant, OwnedVariant)]
#[zbus(signature = "dict")]
pub struct Capability {
    pub available: bool,
    /// Whether normal Wi-Fi keeps working while this protocol is on.
    pub keeps_wifi: bool,
    pub experimental: bool,
    /// A plain sentence that says why it is not available.
    pub reason: Option<String>,
}

/// One finished transfer in the history.
#[derive(Clone, Debug, PartialEq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "dict")]
pub struct HistoryEntry {
    /// Seconds since 1970.
    pub time: u64,
    pub direction: String,
    pub device: String,
    pub files: Vec<String>,
    pub size: u64,
    pub result: String,
}

#[derive(Debug, DBusError)]
#[zbus(prefix = "io.github.v4sj4n.PolyDrop1.Error")]
pub enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// Unknown device or transfer ID.
    NotFound(String),
    /// The protocol cannot run now.
    Unavailable(String),
    /// The device or protocol cannot take this content.
    NotSupported(String),
    /// A path is missing, unreadable or a folder.
    InvalidFile(String),
    /// That device already has a transfer running.
    Busy(String),
}

/// The sentence to show a person for an error from the service.
pub fn explain(error: &zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(_, Some(message), _) => message.clone(),
        zbus::Error::FDO(e) if matches!(**e, zbus::fdo::Error::ServiceUnknown(_)) => {
            "The PolyDrop service is not running. Start polydropd.".into()
        }
        other => other.to_string(),
    }
}

#[proxy(
    interface = "io.github.v4sj4n.PolyDrop1",
    default_service = "io.github.v4sj4n.PolyDrop",
    default_path = "/io/github/v4sj4n/PolyDrop"
)]
pub trait PolyDrop {
    /// 0 seconds hides. [`UNTIL_LOCK`] stays visible until the screen locks.
    fn set_visibility(&self, protocol: &str, seconds: u32) -> zbus::Result<()>;
    fn start_discovery(&self, protocol: &str) -> zbus::Result<()>;
    fn stop_discovery(&self, protocol: &str) -> zbus::Result<()>;
    /// Returns the transfer ID. The paths must be absolute.
    fn send_files(&self, device: &str, paths: &[&str]) -> zbus::Result<String>;
    fn accept_transfer(&self, id: &str) -> zbus::Result<()>;
    fn reject_transfer(&self, id: &str) -> zbus::Result<()>;
    fn cancel_transfer(&self, id: &str) -> zbus::Result<()>;
    fn get_history(&self, limit: u32) -> zbus::Result<Vec<HistoryEntry>>;
    fn clear_history(&self) -> zbus::Result<()>;

    #[zbus(property)]
    fn devices(&self) -> zbus::Result<Vec<Device>>;
    #[zbus(property)]
    fn transfers(&self) -> zbus::Result<Vec<Transfer>>;
    /// The deadline of each protocol in seconds since 1970. 0 is hidden.
    #[zbus(property)]
    fn visibility(&self) -> zbus::Result<std::collections::HashMap<String, u64>>;
    #[zbus(property)]
    fn capabilities(&self) -> zbus::Result<std::collections::HashMap<String, Capability>>;
    #[zbus(property)]
    fn device_name(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_device_name(&self, name: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn download_dir(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_download_dir(&self, path: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn history_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_history_enabled(&self, enabled: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn quick_share_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_quick_share_enabled(&self, enabled: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn allow_unencrypted_hotspot(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_allow_unencrypted_hotspot(&self, enabled: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn airdrop_status(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn airdrop_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_airdrop_enabled(&self, enabled: bool) -> zbus::Result<()>;

    #[zbus(signal)]
    fn transfer_requested(&self, id: String, transfer: Transfer) -> zbus::Result<()>;
    #[zbus(signal)]
    fn transfer_progress(&self, id: String, done: u64, total: u64, speed: u64) -> zbus::Result<()>;
    #[zbus(signal)]
    fn transfer_finished(
        &self,
        id: String,
        state: String,
        message: String,
        paths: Vec<String>,
    ) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn states_survive_the_bus() {
        for (state, name) in TransferState::ALL {
            assert_eq!(state.as_str(), name);
            assert_eq!(TransferState::parse(name), Some(state));
        }
        assert_eq!(TransferState::parse("paused"), None);
    }

    #[test]
    fn title_counts_the_other_files() {
        let mut transfer = Transfer::default();
        assert_eq!(transfer.title(), "Unknown file");
        transfer.files = vec!["a.jpg".into()];
        assert_eq!(transfer.title(), "a.jpg");
        transfer.files.push("b.jpg".into());
        assert_eq!(transfer.title(), "a.jpg and 1 more");
    }
}
