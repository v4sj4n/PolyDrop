//! Aurora's omdrop-awdl owns the radio and the DNS-SD announcement.
//! Only the fixed, system-installed helper runs through polkit.

use std::net::{Ipv6Addr, SocketAddrV6};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use polydrop_dbus::Capability;
use tokio::process::Command;
use tokio::time::timeout;

const HELPER: &str = "/usr/lib/omdrop/omdrop-discoverable";
pub const PEERS: &str = "/usr/lib/omdrop/send-to-peer";
const PKEXEC: &str = "/usr/bin/pkexec";
/// Ours, and optional: omdrop-awdl ends a session but leaves the radio on.
const RADIO_OFF: &str = "/usr/lib/polydrop/polydrop-radio-off";

fn read(path: &str) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// Distinguish a failed transmit test from an interface that is simply idle.
pub fn previous_failure() -> Option<&'static str> {
    (read("/sys/class/net/awdl0/carrier_up_count") == "0"
        && read("/sys/class/net/awdl0/statistics/tx_packets") == "0"
        && read("/sys/class/net/awdl0/statistics/tx_dropped").parse::<u64>().unwrap_or(0) >= 20)
        .then_some("awdl0 has never gained carrier and dropped its test frames. Check for an Aurora kernel with the AWDL carrier fix.")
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
/// it or another app does not. One in use is left alone.
pub async fn tidy() {
    if turns_off()
        && read("/sys/class/net/awdl0/operstate") != "down"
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
    fn only_bind_to_a_ready_scoped_awdl_address() {
        let row = "fe800000000000000000000000000001 0a 40 20 80 awdl0";
        assert_eq!(link_local(row).unwrap().to_string(), "[fe80::1%10]:8771");
        assert!(link_local(&row.replace("awdl0", "wld0")).is_none());
        assert!(link_local(&row.replace(" 80 ", " c0 ")).is_none());
        assert!(link_local(&row.replace("fe80", "2001")).is_none());
    }
}
