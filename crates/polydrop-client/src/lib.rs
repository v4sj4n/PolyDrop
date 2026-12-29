//! What every PolyDrop desktop app shares: a live copy of the service's state,
//! the user's actions, and the words that describe them. No toolkit is used here.

mod client;
mod devices;
mod platform;
mod transfers;

use std::time::{SystemTime, UNIX_EPOCH};

pub use client::{Action, Snapshot, Update, start};
pub use devices::{SHOW_SECONDS, Visibility, by_device, empty_hint, selected, time_left};
pub use platform::Platform;
pub use transfers::{comparison_code, size, status};

/// The mark of the app without its tile, in white.
pub const LOGO: &[u8] = include_bytes!("../assets/logo.svg");

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}
