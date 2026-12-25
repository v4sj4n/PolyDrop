//! Whether a send to a phone on our own network should leave that network.
//!
//! A phone on the router's 2.4 GHz band takes a file at 3 to 4 MB/s, whatever
//! band this computer is on, because every byte crosses that band once. Its own
//! hotspot, on 5 GHz and with no router in between, is many times faster, but
//! Android offers it only to a sender that first connected over Bluetooth, and
//! joining it takes a few seconds and this computer's Wi-Fi.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// The access point frequency each phone on the network published, in MHz.
static FREQUENCIES: LazyLock<Mutex<HashMap<String, u32>>> = LazyLock::new(Mutex::default);

/// Where each phone answers on the network this computer shares with it.
static ADDRESSES: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Mutex::default);

/// When a phone's hotspot last turned out to be out of reach.
static FAILURES: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Mutex::default);

/// How long to use the shared network after that. Each try costs the receiver a
/// second prompt, and nothing announces that the next one would go better.
const AFTER_FAILURE: Duration = Duration::from_secs(600);

/// Bytes a second to expect through the router while the phone is on 2.4 GHz
/// (measured with a Galaxy S25 Ultra), and otherwise.
const SHARED_2_4_GHZ: f64 = 3.5e6;
const SHARED_5_GHZ: f64 = 30e6;
/// The same for the phone's hotspot, and what it takes to get onto it.
const DIRECT: f64 = 40e6;
const DIRECT_SETUP: Duration = Duration::from_secs(8);

/// Record what the phone called `name` says about its network.
pub fn note_frequency(name: &str, mhz: Option<u32>) {
    if let (Some(mhz), Ok(mut known)) = (mhz, FREQUENCIES.lock()) {
        known.insert(name.to_owned(), mhz);
    }
}

/// Record where the phone called `name` answers on the shared network, or that
/// it has left it.
pub fn note_network_address(name: &str, address: Option<&str>) {
    if let Ok(mut known) = ADDRESSES.lock() {
        match address {
            Some(address) => known.insert(name.to_owned(), address.to_owned()),
            None => known.remove(name),
        };
    }
}

/// Where the phone called `name` answers on the shared network.
pub fn network_address(name: &str) -> Option<String> {
    ADDRESSES.lock().ok()?.get(name).cloned()
}

/// Record that the hotspot of the phone called `name` could not be used.
pub fn note_failure(name: &str) {
    if let Ok(mut failures) = FAILURES.lock() {
        failures.insert(name.to_owned(), Instant::now());
    }
}

fn failed_lately(name: &str) -> bool {
    FAILURES.lock().is_ok_and(|failures| {
        failures
            .get(name)
            .is_some_and(|at| at.elapsed() < AFTER_FAILURE)
    })
}

/// Whether `bytes` arrive clearly sooner over the phone's own hotspot. A phone
/// that does not say which band it is on is left where it is.
fn is_faster(bytes: u64, mhz: Option<u32>) -> bool {
    let shared = match mhz {
        Some(2400..=2500) => SHARED_2_4_GHZ,
        _ => SHARED_5_GHZ,
    };
    let bytes = bytes as f64;
    DIRECT_SETUP.as_secs_f64() + bytes / DIRECT < 0.8 * bytes / shared
}

/// Whether the device found at this Bluetooth address can be sent to with no
/// network in common.
pub async fn reachable_over_bluetooth(address: &str) -> bool {
    (super::classic_address(address).is_some() || super::discovered_psm(address).is_some())
        && super::can_join().await
}

/// Whether `bytes` to the phone called `name` are worth making room for its
/// hotspot: AirDrop's radio has to be off for that.
pub fn worth_a_direct_link(name: &str, bytes: u64) -> bool {
    let mhz = FREQUENCIES.lock().ok().and_then(|f| f.get(name).copied());
    is_faster(bytes, mhz) && !failed_lately(name) && super::fast_bluetooth_address(name).is_some()
}

/// The Bluetooth address to start the send from, if `files` should go to the
/// phone called `name` over its own hotspot.
pub async fn direct_address(name: &str, files: &[String]) -> Option<String> {
    let address = super::fast_bluetooth_address(name)?;
    let mut bytes = 0;
    for file in files {
        bytes += std::fs::metadata(file).ok()?.len();
    }
    let mhz = FREQUENCIES.lock().ok()?.get(name).copied();
    let forced = std::env::var_os("RQS_ALWAYS_DIRECT").is_some();
    let slow = super::scans_are_slow();
    let go = (forced || is_faster(bytes, mhz) && !slow && !failed_lately(name))
        && super::can_join().await;
    debug!("Direct link: {bytes} B, the phone is on {mhz:?} MHz, scans are slow: {slow}: {go}");
    go.then_some(address)
}

#[cfg(test)]
mod tests {
    use super::is_faster;

    #[test]
    fn only_a_large_file_to_a_phone_on_the_slow_band_leaves_the_network() {
        assert!(is_faster(100_000_000, Some(2412)));
        assert!(!is_faster(10_000_000, Some(2412)));
        assert!(!is_faster(100_000_000, Some(5220)));
        assert!(!is_faster(100_000_000, None));
    }
}
