//! Aurora's omdrop-awdl owns the radio and the DNS-SD announcement.
//! Only the fixed, system-installed helper runs through polkit.

use std::net::{Ipv6Addr, SocketAddr, SocketAddrV6};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use polydrop_dbus::Capability;
use tokio::net::TcpStream;
use tokio::process::Command;
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};

const HELPER: &str = "/usr/lib/omdrop/omdrop-discoverable";
pub const PEERS: &str = "/usr/lib/omdrop/send-to-peer";
const PKEXEC: &str = "/usr/bin/pkexec";
/// Ours, and optional: omdrop-awdl ends a session but leaves the radio on.
const RADIO_OFF: &str = "/usr/lib/polydrop/polydrop-radio-off";
/// Ours, and optional: warms the radio up before a session, and gives AirDrop
/// most of its time during a transfer.
const RADIO_SHARE: &str = "/usr/lib/polydrop/polydrop-radio-share";

fn read(path: &str) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// Frames a start drops by the time it has turned the radio off and on once.
/// A radio that only needed that has gained carrier by then.
const HOPELESS: u64 = 60;

/// Why the radio will not start with the driver that is loaded, if it has shown
/// that. The counters begin again with a new interface, so with a new driver.
pub fn previous_failure() -> Option<&'static str> {
    let read = |name| read(&format!("/sys/class/net/awdl0/{name}"));
    never_transmits(
        &read("carrier_up_count"),
        &read("statistics/tx_packets"),
        &read("statistics/tx_dropped"),
    )
    .then_some(
        "This kernel's Wi-Fi driver cannot start the AirDrop radio. \
         Update linux-aurora to a version with the AWDL carrier fix (#8039), then restart.",
    )
}

/// Distinguish a failed transmit test from an interface that is simply idle.
fn never_transmits(carrier_ups: &str, sent: &str, dropped: &str) -> bool {
    carrier_ups == "0" && sent == "0" && dropped.parse().is_ok_and(|n: u64| n >= HOPELESS)
}

/// Waits until a start that is running has turned out to be pointless.
pub async fn failure() -> &'static str {
    loop {
        if let Some(reason) = previous_failure() {
            return reason;
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Every Apple Silicon Mac lists this after its model and chip.
fn is_apple_silicon(compatible: &str) -> bool {
    compatible.split('\0').any(|s| s == "apple,arm-platform")
}

pub fn capability() -> Capability {
    let reason = if !is_apple_silicon(&read("/proc/device-tree/compatible")) {
        Some("Experimental AirDrop needs an Apple Silicon Mac running Aurora Linux.")
    } else if !Path::new("/sys/module/brcmfmac").is_dir() {
        Some("AirDrop needs a Mac with Broadcom Wi-Fi. Its brcmfmac driver is not loaded.")
    } else if read("/sys/module/brcmfmac/parameters/awdl") != "1" {
        Some("AirDrop needs an Aurora kernel with AWDL enabled in brcmfmac.")
    } else if ![HELPER, PEERS, PKEXEC]
        .iter()
        .all(|p| Path::new(p).is_file())
    {
        Some("Install Aurora’s omdrop-awdl package and polkit, then restart PolyDrop.")
    } else {
        None
    };
    Capability {
        available: reason.is_none(),
        keeps_wifi: true,
        experimental: true,
        reason: reason.map(str::to_owned),
    }
}

fn helper(action: &str) -> Command {
    let mut cmd = as_root(HELPER);
    cmd.arg(action);
    cmd
}

fn as_root(program: &str) -> Command {
    let mut cmd = Command::new(PKEXEC);
    cmd.args(["--disable-internal-agent", program])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    cmd
}

pub async fn visible() -> Result<bool> {
    let output = timeout(
        Duration::from_secs(5),
        Command::new(HELPER)
            .args(["status", "--json"])
            .kill_on_drop(true)
            .output(),
    )
    .await??;
    ensure!(
        output.status.success(),
        "Could not check the AirDrop radio."
    );
    let status: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    status["visible"]
        .as_bool()
        .context("Unexpected response from omdrop-awdl.")
}

pub async fn start(seconds: u32) -> Result<()> {
    share("warm").await;
    let status = helper("start").arg(seconds.to_string()).status().await?;
    match status.code() {
        Some(0) => Ok(()),
        Some(3) => bail!(
            "The AirDrop radio failed its transmit test. Check for an Aurora kernel with the AWDL carrier fix, then retry."
        ),
        Some(4) => bail!("The AWDL interface could not start. Check Wi-Fi and the Aurora driver."),
        Some(5) => bail!("Another AirDrop session is already starting or running."),
        _ => bail!("Could not start omdrop-awdl. Check polkit access from your desktop session."),
    }
}

/// Without this AirDrop still works, but starts 13 seconds later and sends at a
/// quarter of the speed.
async fn share(mode: &str) {
    if !Path::new(RADIO_SHARE).is_file() {
        tracing::debug!("{RADIO_SHARE} is not installed; AirDrop starts and sends slower");
        return;
    }
    let mut cmd = as_root(RADIO_SHARE);
    match timeout(Duration::from_secs(75), cmd.arg(mode).status()).await {
        Ok(Ok(status)) if status.success() => tracing::debug!("AirDrop radio: {mode}"),
        result => tracing::warn!("Could not set the AirDrop radio to {mode}: {result:?}"),
    }
}

/// How many transfers want most of the radio's time, and whether they have it.
static FAST: tokio::sync::Mutex<(i32, bool)> = tokio::sync::Mutex::const_new((0, false));

/// The count goes below zero for a moment if a transfer's end overtakes its
/// start, so only its sign matters.
fn change(state: &mut (i32, bool), by: i32) -> Option<&'static str> {
    state.0 += by;
    let fast = state.0 > 0;
    (fast != std::mem::replace(&mut state.1, fast)).then_some(if fast { "fast" } else { "normal" })
}

async fn want(by: i32) {
    let mut state = FAST.lock().await;
    if let Some(mode) = change(&mut state, by) {
        share(mode).await;
    }
}

/// Whether a transfer has most of the radio's time.
pub async fn boosted() -> bool {
    FAST.lock().await.1
}

/// Most of the radio's time, until it is dropped.
struct Fast(());

impl Fast {
    fn new() -> Self {
        tokio::spawn(want(1));
        Self(())
    }
}

impl Drop for Fast {
    fn drop(&mut self) {
        // Without a runtime the daemon is ending, which turns the radio off.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(want(-1));
        }
    }
}

/// A second handle on an AirDrop connection, to see whether data arrives.
pub struct Link(OwnedFd);

impl Link {
    /// `None` for a connection that is not on the AirDrop radio.
    pub fn new(stream: &TcpStream) -> Option<Self> {
        let SocketAddr::V6(addr) = stream.peer_addr().ok()? else {
            return None;
        };
        if !addr.ip().is_unicast_link_local() {
            return None;
        }
        let link = Self(stream.as_fd().try_clone_to_owned().ok()?);
        link.retry_soon();
        Some(link)
    }

    /// The radios lose each other for a moment now and then. TCP doubles its
    /// wait after each lost packet: in one failed transfer to 24 seconds, by
    /// when the phone had given up. Kernels before 6.15 do not have the option.
    fn retry_soon(&self) {
        let longest: libc::c_int = 1000;
        // SAFETY: the pointer and length describe `longest`, which outlives the call.
        let result = unsafe {
            libc::setsockopt(
                self.0.as_raw_fd(),
                libc::IPPROTO_TCP,
                TCP_RTO_MAX_MS,
                (&raw const longest).cast(),
                size_of_val(&longest) as libc::socklen_t,
            )
        };
        if result != 0 {
            let e = std::io::Error::last_os_error();
            tracing::debug!("AirDrop retries lost packets late: {e}");
        }
    }

    /// Bytes that the other device has confirmed, and bytes it has sent.
    fn moved(&self) -> Option<u64> {
        let mut info = [0u8; TCP_INFO_BYTES];
        let mut length = info.len() as libc::socklen_t;
        // SAFETY: the kernel writes at most `length` bytes into `info`.
        let result = unsafe {
            libc::getsockopt(
                self.0.as_raw_fd(),
                libc::IPPROTO_TCP,
                libc::TCP_INFO,
                info.as_mut_ptr().cast(),
                &raw mut length,
            )
        };
        if result != 0 || (length as usize) < info.len() {
            return None;
        }
        let at = |n: usize| u64::from_ne_bytes(info[n..n + 8].try_into().unwrap());
        Some(at(120) + at(128))
    }
}

/// From `linux/tcp.h`. The `libc` crate has neither this option nor the two
/// counters that end at this size of `tcp_info`.
const TCP_RTO_MAX_MS: libc::c_int = 44;
const TCP_INFO_BYTES: usize = 136;

const TICK: Duration = Duration::from_millis(100);
/// Ticks without data after which the radios have lost each other. On the fast
/// schedule the longest pause is a quarter of a second.
const STILL: u32 = 15;
/// Bytes that show that the radios reach each other.
const FLOWING: u64 = 64 << 10;
const STALLS: u32 = 3;

/// Decides when a transfer gets most of the radio's time: once its data flows,
/// and until that stops.
#[derive(Default)]
struct Pace {
    moved: u64,
    since: u64,
    still: u32,
    stalls: u32,
    fast: bool,
}

impl Pace {
    fn new(moved: u64) -> Self {
        Self {
            moved,
            since: moved,
            ..Self::default()
        }
    }

    fn step(&mut self, moved: u64) -> bool {
        self.still = if moved > self.moved {
            0
        } else {
            self.still + 1
        };
        self.moved = moved;
        if self.fast && self.still >= STILL {
            self.fast = false;
            self.stalls += 1;
            self.since = moved;
        } else if !self.fast && self.stalls < STALLS && moved - self.since >= FLOWING {
            self.fast = true;
        }
        self.fast
    }
}

/// Gives AirDrop most of the Wi-Fi adapter's time while the data of one
/// connection flows, until it is dropped. Other Wi-Fi traffic is slow meanwhile.
pub struct Boost(JoinHandle<()>);

impl Boost {
    pub fn new(link: Link) -> Self {
        Self(tokio::spawn(async move {
            let Some(moved) = link.moved() else { return };
            let mut pace = Pace::new(moved);
            let mut fast = None;
            loop {
                sleep(TICK).await;
                let Some(moved) = link.moved() else { return };
                match (pace.step(moved), fast.is_some()) {
                    (true, false) => fast = Some(Fast::new()),
                    (false, true) => {
                        tracing::debug!("AirDrop data stopped at {moved} bytes");
                        fast = None;
                    }
                    _ => {}
                }
            }
        }))
    }
}

impl Drop for Boost {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn stop() -> Result<()> {
    let status = timeout(Duration::from_secs(20), helper("stop").status()).await??;
    ensure!(
        status.success(),
        "Could not stop the AirDrop radio. Check omdrop-awdl."
    );
    turn_off().await;
    Ok(())
}

/// Whether ending a session frees the Wi-Fi adapter.
pub fn turns_off() -> bool {
    Path::new(RADIO_OFF).is_file()
}

/// Turn off a radio that a session left on, because PolyDrop did not get to end
/// it or another app does not. One in use is left alone. An interface that is
/// down says nothing: after Wi-Fi was switched off and on, the firmware still
/// had the radio on, and scans took 17 seconds.
pub async fn tidy() {
    if turns_off()
        && Path::new("/sys/class/net/awdl0").is_dir()
        && visible().await.is_ok_and(|visible| !visible)
    {
        turn_off().await;
    }
}

/// The session is over either way. A radio left on slows Wi-Fi down, no more.
async fn turn_off() {
    if !turns_off() {
        tracing::debug!("{RADIO_OFF} is not installed; the AirDrop radio stays on");
        return;
    }
    match timeout(Duration::from_secs(20), as_root(RADIO_OFF).status()).await {
        Ok(Ok(status)) if status.success() => tracing::debug!("AirDrop radio is off"),
        result => tracing::warn!("The AirDrop radio stays on: {result:?}"),
    }
}

pub fn address() -> Result<SocketAddrV6> {
    ensure!(
        read("/sys/class/net/awdl0/carrier") == "1",
        "awdl0 has no carrier. Check for the Aurora AWDL carrier fix."
    );
    link_local(&read("/proc/net/if_inet6")).context("awdl0 has no usable link-local IPv6 address.")
}

fn link_local(rows: &str) -> Option<SocketAddrV6> {
    rows.lines().find_map(|row| {
        let fields: Vec<_> = row.split_whitespace().collect();
        let [ip, index, _, "20", flags, "awdl0"] = fields.as_slice() else {
            return None;
        };
        let ip = Ipv6Addr::from(u128::from_str_radix(ip, 16).ok()?);
        let index = u32::from_str_radix(index, 16).ok()?;
        let flags = u32::from_str_radix(flags, 16).ok()?;
        // Tentative addresses and those that failed duplicate detection cannot be bound.
        (index != 0 && ip.is_unicast_link_local() && flags & 0x48 == 0)
            .then(|| SocketAddrV6::new(ip, 8771, 0, index))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_every_apple_silicon_mac() {
        for mac in [
            "apple,j704\0apple,t8142\0apple,arm-platform\0",
            "apple,j616s\0apple,t6040\0apple,arm-platform\0",
        ] {
            assert!(is_apple_silicon(mac));
        }
        assert!(!is_apple_silicon("raspberrypi,5-model-b\0brcm,bcm2712\0"));
        assert!(!is_apple_silicon(""));
    }

    #[test]
    fn the_radio_switches_once_for_overlapping_transfers() {
        let mut state = (0, false);
        let mut run = |by| change(&mut state, by);
        assert_eq!(run(1), Some("fast"));
        assert_eq!(run(1), None);
        assert_eq!(run(-1), None);
        assert_eq!(run(-1), Some("normal"));
        // An end that overtakes its start must not leave the radio fast.
        assert_eq!(run(-1), None);
        assert_eq!(run(1), None);
        assert_eq!(run(1), Some("fast"));
        assert_eq!(run(-1), Some("normal"));
    }

    #[test]
    fn the_radio_is_fast_only_while_data_flows() {
        let mut pace = Pace::new(1000);
        // A link that never worked stays on the shared schedule.
        assert!((0..100).all(|_| !pace.step(1000)));
        let mut moved = 1000 + FLOWING;
        for _ in 0..STALLS {
            assert!(pace.step(moved));
            // A short pause is normal.
            assert!((1..STILL).all(|_| pace.step(moved)));
            assert!(!pace.step(moved));
            // The retries of a link that is still lost are not a flow.
            moved += 1000;
            assert!(!pace.step(moved));
            moved += FLOWING;
        }
        // One that keeps failing no longer gets it.
        assert!(!pace.step(moved));
    }

    #[tokio::test]
    async fn counts_the_bytes_that_arrived() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (a, b) = tokio::join!(
            TcpStream::connect(listener.local_addr().unwrap()),
            listener.accept()
        );
        let (mut a, (mut b, _)) = (a.unwrap(), b.unwrap());
        assert!(Link::new(&a).is_none(), "not on the AirDrop radio");
        let link = Link(a.as_fd().try_clone_to_owned().unwrap());
        link.retry_soon();
        let before = link.moved().unwrap();
        a.write_all(&[1; 5000]).await.unwrap();
        b.read_exact(&mut [0; 5000]).await.unwrap();
        b.write_all(&[1; 300]).await.unwrap();
        a.read_exact(&mut [0; 300]).await.unwrap();
        assert_eq!(link.moved().unwrap() - before, 5300);
    }

    #[test]
    fn an_idle_or_working_radio_is_not_a_broken_one() {
        // The 16-inch M4 Pro on 7.4.0-aurora26, without the carrier fix.
        assert!(never_transmits("0", "0", "140"));
        assert!(!never_transmits("0", "0", "20"));
        assert!(!never_transmits("1", "0", "140"));
        assert!(!never_transmits("0", "3", "140"));
        assert!(!never_transmits("", "", ""));
    }

    #[test]
    fn only_bind_to_a_ready_scoped_awdl_address() {
        let row = "fe800000000000000000000000000001 0a 40 20 80 awdl0";
        assert_eq!(link_local(row).unwrap().to_string(), "[fe80::1%10]:8771");
        assert!(link_local(&row.replace("awdl0", "wld0")).is_none());
        assert!(link_local(&row.replace(" 80 ", " c0 ")).is_none());
        assert!(link_local(&row.replace("fe80", "2001")).is_none());
    }
}
