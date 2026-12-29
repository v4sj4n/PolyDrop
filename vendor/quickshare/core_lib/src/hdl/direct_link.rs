//! Whether a send to a phone on our own network should leave that network.
//!
//! A phone on the router's 2.4 GHz band takes a file at 3 to 4 MB/s, whatever
//! band this computer is on, because every byte crosses that band once. Its own
//! hotspot, on 5 GHz and with no router in between, is many times faster, but
//! Android offers it only to a sender that first connected over Bluetooth, and
//! joining it takes a few seconds and this computer's Wi-Fi.

use std::collections::VecDeque;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    LazyLock, Mutex,
};
use std::time::{Duration, Instant};

/// Most peer entries retained per cache. Names come from unauthenticated mDNS
/// and BLE advertisements, so matching `blea_discovery::MAX_PEERS` prevents
/// unbounded memory growth from fabricated names.
const MAX_PEERS: usize = 64;

struct BoundedMap<V> {
    entries: VecDeque<(String, V)>,
    cap: usize,
}

impl<V> BoundedMap<V> {
    fn new(cap: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            cap,
        }
    }

    fn insert(&mut self, key: String, value: V) {
        self.entries.retain(|(existing, _)| existing != &key);
        if self.entries.len() >= self.cap {
            self.entries.pop_front();
        }
        self.entries.push_back((key, value));
    }

    fn remove(&mut self, key: &str) {
        self.entries.retain(|(existing, _)| existing != key);
    }

    fn get(&self, key: &str) -> Option<&V> {
        self.entries
            .iter()
            .find(|(existing, _)| existing == key)
            .map(|(_, value)| value)
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// The access point frequency each phone on the network published, in MHz.
static FREQUENCIES: LazyLock<Mutex<BoundedMap<u32>>> =
    LazyLock::new(|| Mutex::new(BoundedMap::new(MAX_PEERS)));

/// Where each phone answers on the network this computer shares with it.
static ADDRESSES: LazyLock<Mutex<BoundedMap<(String, [u8; 4])>>> =
    LazyLock::new(|| Mutex::new(BoundedMap::new(MAX_PEERS)));

/// When a phone's hotspot last turned out to be out of reach.
static FAILURES: LazyLock<Mutex<BoundedMap<(Instant, bool)>>> =
    LazyLock::new(|| Mutex::new(BoundedMap::new(MAX_PEERS)));

/// How long to use the shared network after that. Each try costs the receiver a
/// second prompt, and nothing announces that the next one would go better.
const AFTER_FAILURE: Duration = Duration::from_secs(600);

/// How fast the last large file reached each phone through the router, in bytes
/// a second, and when.
static SPEEDS: LazyLock<Mutex<BoundedMap<(f64, Instant, bool)>>> =
    LazyLock::new(|| Mutex::new(BoundedMap::new(MAX_PEERS)));

/// How long that says something about the next one. The computer or the phone
/// may be on another network by then.
const SPEED_AGE: Duration = Duration::from_secs(3600);

/// The smallest file whose time says more about the network than about buffers.
const TELLING: u64 = 20_000_000;

/// Bytes a second to expect through the router while the phone is on 2.4 GHz
/// (measured with a Galaxy S25 Ultra), and otherwise. Every byte crosses the
/// air twice, so 5 GHz gives half of what the adapter is capable of at best; 11
/// MB/s was measured on a busy office network.
const SHARED_2_4_GHZ: f64 = 3.5e6;
const SHARED_5_GHZ: f64 = 15e6;
/// The same for the phone's hotspot, and what it takes to get onto it.
const DIRECT: f64 = 40e6;
const DIRECT_SETUP: Duration = Duration::from_secs(8);
const NORMAL_SCAN: Duration = Duration::from_millis(4500);
const AWDL_SCAN: Duration = Duration::from_millis(17500);
const SHARED_WITH_AWDL: f64 = 12e6;

/// Cover startup and shutdown as well as the time omdrop advertises.
static AIRDROP_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_airdrop_active(active: bool) {
    AIRDROP_ACTIVE.store(active, Ordering::Release);
}

pub(super) fn airdrop_active() -> bool {
    AIRDROP_ACTIVE.load(Ordering::Acquire)
        || std::path::Path::new("/run/awdl-discoverable/until").exists()
}

/// Record what the phone called `name` says about its network.
pub fn note_frequency(name: &str, mhz: Option<u32>) {
    if let (Some(mhz), Ok(mut known)) = (mhz, FREQUENCIES.lock()) {
        known.insert(name.to_owned(), mhz);
    }
}

/// The Nearby endpoint appears in both advertisements. It is a routing
/// hint only. The pairing code remains the way to verify the other device.
fn advertised_endpoint(fullname: &str) -> Option<[u8; 4]> {
    use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
    let label = fullname.split('.').next()?;
    let record = BASE64_URL_SAFE_NO_PAD.decode(label).ok()?;
    if record.first() != Some(&0x23) || record.get(5..8)? != [0xfc, 0x9f, 0x5e] {
        return None;
    }
    record.get(1..5)?.try_into().ok()
}

pub fn note_network_address(name: &str, address: &str, fullname: &str) {
    if let Ok(mut known) = ADDRESSES.lock() {
        if let Some(endpoint) = advertised_endpoint(fullname) {
            known.insert(name.to_owned(), (address.to_owned(), endpoint));
        } else {
            known.remove(name);
        }
    }
}

pub fn forget_network_address(name: &str, address: &str, fullname: &str) {
    if let Ok(mut known) = ADDRESSES.lock() {
        if known
            .get(name)
            .is_some_and(|(addr, id)| addr == address && Some(*id) == advertised_endpoint(fullname))
        {
            known.remove(name);
        }
    }
}

pub(super) fn clear_network_addresses() {
    if let Ok(mut known) = ADDRESSES.lock() {
        known.entries.clear();
    }
}

pub fn network_address(name: &str, bluetooth: &str) -> Option<String> {
    matching_address(name, super::radio_endpoint(bluetooth)?)
}

fn matching_address(name: &str, endpoint: [u8; 4]) -> Option<String> {
    let known = ADDRESSES.lock().ok()?;
    let (addr, id) = known.get(name)?;
    (*id == endpoint).then(|| addr.clone())
}

/// Record that `bytes` took this long to reach the phone called `name` through
/// the router.
pub fn note_shared_speed(name: &str, bytes: u64, took: Duration) {
    if bytes < TELLING || took.is_zero() {
        return;
    }
    let speed = bytes as f64 / took.as_secs_f64();
    debug!("Direct link: {:.1} MB/s through the router", speed / 1e6);
    if let Ok(mut known) = SPEEDS.lock() {
        known.insert(
            name.to_owned(),
            (speed, Instant::now(), super::sharing_with_airdrop()),
        );
    }
}

fn shared_speed(name: &str, awdl: bool) -> Option<f64> {
    let (speed, at, was_sharing) = *SPEEDS.lock().ok()?.get(name)?;
    (was_sharing == awdl && at.elapsed() < SPEED_AGE).then_some(speed)
}

/// Record that the hotspot of the phone called `name` could not be used.
pub fn note_failure(name: &str) {
    if let Ok(mut failures) = FAILURES.lock() {
        failures.insert(
            name.to_owned(),
            (Instant::now(), crate::allow_unencrypted_hotspot()),
        );
    }
}

fn failed_lately(name: &str) -> bool {
    FAILURES.lock().is_ok_and(|failures| {
        failures.get(name).is_some_and(|(at, mode)| {
            at.elapsed() < AFTER_FAILURE && *mode == crate::allow_unencrypted_hotspot()
        })
    })
}

/// Estimated time saved after reserving a 20% margin for variable radio
/// conditions. An idle AWDL interface increases the setup cost, but does
/// not rule out direct transfers of arbitrarily large files.
fn savings(
    bytes: u64,
    mhz: Option<u32>,
    measured: Option<f64>,
    awdl: bool,
    scan: Option<Duration>,
) -> Duration {
    let shared = measured.unwrap_or(match mhz {
        Some(2400..=2500) => SHARED_2_4_GHZ,
        _ if awdl => SHARED_WITH_AWDL,
        _ => SHARED_5_GHZ,
    });
    let scan = scan.unwrap_or(if awdl { AWDL_SCAN } else { NORMAL_SCAN });
    let setup = DIRECT_SETUP + scan.saturating_sub(NORMAL_SCAN);
    let bytes = bytes as f64;
    Duration::try_from_secs_f64(0.8 * bytes / shared - bytes / DIRECT - setup.as_secs_f64())
        .unwrap_or_default()
}

fn eligible(active: bool, enabled: bool, forced: bool, failed: bool, gain: Duration) -> bool {
    !active && enabled && (forced || (!failed && !gain.is_zero()))
}

/// Whether the device found at this Bluetooth address can be sent to with no
/// network in common.
pub async fn reachable_over_bluetooth(address: &str) -> bool {
    (super::classic_address(address).is_some() || super::discovered_psm(address).is_some())
        && super::can_join().await
}

/// Whether `bytes` to the phone called `name` are worth making room for its
/// hotspot. Only pause AirDrop when a
/// fast Bluetooth address is already known; otherwise a LAN-only phone with
/// Bluetooth off would tear down AirDrop for nothing.
pub fn worth_a_direct_link(name: &str, bytes: u64) -> bool {
    let mhz = FREQUENCIES.lock().ok().and_then(|f| f.get(name).copied());
    let gain = savings(
        bytes,
        mhz,
        shared_speed(name, false),
        false,
        super::last_scan(false),
    );
    eligible(
        false,
        super::send_wifi_upgrade_enabled(),
        false,
        failed_lately(name),
        gain,
    ) && super::fast_bluetooth_address(name).is_some_and(|bt| network_address(name, &bt).is_some())
}

/// The Bluetooth address to start the send from, if `files` should go to the
/// phone called `name` over its own hotspot.
pub async fn direct_address(name: &str, selected: &str, files: &[String]) -> Option<String> {
    let mut bytes = 0u64;
    for file in files {
        bytes = bytes.checked_add(std::fs::metadata(file).ok()?.len())?;
    }
    let mhz = FREQUENCIES.lock().ok()?.get(name).copied();
    let forced = std::env::var_os("RQS_ALWAYS_DIRECT").is_some();
    let awdl = super::sharing_with_airdrop();
    let active = airdrop_active();
    let scan = super::last_scan(awdl);
    let measured = shared_speed(name, awdl);
    let gain = savings(bytes, mhz, measured, awdl, scan);
    let failed = failed_lately(name);
    let enabled = super::send_wifi_upgrade_enabled();
    let try_direct = eligible(active, enabled, forced, failed, gain);
    info!(target: "rqs_lib::transport",
        "Direct link: bytes={bytes} MHz={mhz:?} LAN_Bps={measured:?} AWDL={awdl} AirDrop_active={active} scan={scan:?} enabled={enabled} recent_failure={failed} try={try_direct}");
    if !try_direct || !super::can_join().await {
        return None;
    }
    // Never spend the expected savings waiting for a missing radio.
    let wait = super::wait_for_fast_bluetooth_address(name);
    // The margin is a routing threshold. Waiting up to the estimated
    // break-even time still lets a slow GATT discovery win on a large file.
    let shared = measured.unwrap_or(match mhz {
        Some(2400..=2500) => SHARED_2_4_GHZ,
        _ if awdl => SHARED_WITH_AWDL,
        _ => SHARED_5_GHZ,
    });
    let budget = gain + Duration::from_secs_f64(0.2 * bytes as f64 / shared);
    let address = if forced {
        wait.await
    } else {
        tokio::time::timeout(budget, wait).await.ok().flatten()
    };
    let address = address.filter(|bt| network_address(name, bt).as_deref() == Some(selected));
    if address.is_none() {
        info!(target: "rqs_lib::transport", "Using LAN: no matching Bluetooth and network endpoints");
    }
    address
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_faster(bytes: u64, mhz: Option<u32>, speed: Option<f64>) -> bool {
        !savings(bytes, mhz, speed, false, None).is_zero()
    }

    #[test]
    fn idle_awdl_adds_scan_cost_and_active_airdrop_blocks_switching() {
        let gain = savings(536_870_912, Some(5200), None, true, None);
        assert!(eligible(false, true, false, false, gain));
        assert!(!eligible(true, true, true, false, gain));
        assert!(!eligible(false, false, true, false, gain));
        assert!(!eligible(false, true, false, true, gain));
        assert!(savings(100_000_000, Some(5200), None, true, None).is_zero());
        assert!(savings(536_870_912, Some(5200), Some(22e6), true, None).is_zero());
        assert!(savings(536_870_912, Some(5200), None, false, Some(AWDL_SCAN)).is_zero());
    }

    #[test]
    fn a_name_cannot_bridge_different_endpoints_or_stale_removals() {
        let name = "cross-radio-test";
        let old = crate::utils::gen_mdns_name(*b"old1");
        let new = crate::utils::gen_mdns_name(*b"new2");
        note_network_address(name, "127.0.0.1:1", &old);
        note_network_address(name, "127.0.0.1:2", &new);
        forget_network_address(name, "127.0.0.1:1", &old);
        assert_eq!(matching_address(name, *b"old1"), None);
        assert_eq!(
            matching_address(name, *b"new2").as_deref(),
            Some("127.0.0.1:2")
        );
        forget_network_address(name, "127.0.0.1:2", &new);
        assert_eq!(matching_address(name, *b"new2"), None);
    }

    #[test]
    fn nearby_service_identifies_the_endpoint() {
        let label = crate::utils::gen_mdns_name(*b"ABCD");
        assert_eq!(
            super::advertised_endpoint(&format!("{label}._FC9F5ED42C8A._tcp.local.")),
            Some(*b"ABCD")
        );
        assert_eq!(super::advertised_endpoint("not a service"), None);
        assert_eq!(super::advertised_endpoint("AA"), None);
    }

    #[test]
    fn only_a_file_that_gains_from_it_leaves_the_network() {
        assert!(is_faster(100_000_000, Some(2412), None));
        assert!(!is_faster(10_000_000, Some(2412), None));
        assert!(!is_faster(100_000_000, Some(5220), None));
        assert!(!is_faster(100_000_000, None, None));
        assert!(is_faster(536_870_912, Some(5200), None));
    }

    #[test]
    fn the_measured_speed_beats_the_band() {
        assert!(is_faster(200_000_000, Some(5200), Some(11.3e6)));
        assert!(!is_faster(536_870_912, Some(5200), Some(60e6)));
        assert!(!is_faster(100_000_000, Some(2412), Some(30e6)));
    }

    #[test]
    fn bounded_map_caps_entries_and_evicts_oldest() {
        let mut map = super::BoundedMap::new(super::MAX_PEERS);
        for i in 0..(super::MAX_PEERS + 10) {
            map.insert(format!("peer-{i}"), i);
        }
        assert_eq!(map.len(), super::MAX_PEERS);
        assert_eq!(map.get("peer-0"), None);
        assert_eq!(map.get("peer-9"), None);
        assert_eq!(map.get("peer-10"), Some(&10));
        let newest = super::MAX_PEERS + 9;
        assert_eq!(map.get(&format!("peer-{newest}")), Some(&newest));
    }

    #[test]
    fn worth_a_direct_link_requires_known_fast_bluetooth_address() {
        assert!(!super::worth_a_direct_link(
            "lan-only-no-bluetooth-test-peer",
            1_000_000_000
        ));
    }
}
