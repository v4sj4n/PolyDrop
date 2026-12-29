//! Join a phone's hotspot through NetworkManager, for the WIFI_HOTSPOT
//! bandwidth upgrade when we are the sender. `wifi_join_win` says what the
//! phone offers; this is the same job on Linux, and needs no root: the desktop
//! user may switch Wi-Fi networks, and that is all this does.
//!
//! The computer stays on its own network until a scan has shown the phone's,
//! and until the receiver has accepted. Leaving first and looking afterwards
//! cost the transfer up to a minute without any network when a scan stalled:
//! some adapters sit on one for 16 to 25 seconds.
//!
//! The connection belongs to this process. NetworkManager is told to keep it
//! in memory only and to end it when our bus connection does, so even a crash
//! in the middle of a transfer puts the computer back on its own network.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context};
use futures::StreamExt;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use zbus::proxy::CacheProperties;
use zbus::{Connection, OwnedObjectPath, OwnedVariant, Proxy, Variant};

const SERVICE: &str = "org.freedesktop.NetworkManager";
const ROOT: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIRELESS: &str = "org.freedesktop.NetworkManager.Device.Wireless";
const ACCESS_POINT: &str = "org.freedesktop.NetworkManager.AccessPoint";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";

/// NM_DEVICE_TYPE_WIFI.
const DEVICE_WIFI: u32 = 2;
/// NM_DEVICE_STATE_DISCONNECTED. Below it the device is unmanaged or its radio
/// is off.
const DEVICE_DISCONNECTED: u32 = 30;
/// NM_ACTIVE_CONNECTION_STATE_ACTIVATED: connected, address and all.
const ACTIVE_ACTIVATED: u32 = 2;
/// NM_ACTIVE_CONNECTION_STATE_DEACTIVATING.
const ACTIVE_DEACTIVATING: u32 = 3;

/// How long to look for the phone's network once the receiver has accepted. A
/// phone that never brings it up tells nobody.
const SEARCH_BOUND: Duration = Duration::from_secs(20);

/// How long associating and getting an address may take, for each try. It took
/// under a second in ten joins. In another the phone refused the first
/// association, took the second 3 seconds later and then gave no address.
const JOIN_BOUND: Duration = Duration::from_secs(6);

/// A second join is cheaper than the way back, which asks the receiver again.
const JOIN_TRIES: u32 = 2;

/// How long a scan stays good enough to join from. The supplicant connects
/// straight from one that is under 5 seconds old, and scans again otherwise.
const FRESH: Duration = Duration::from_secs(4);

/// How long a measured scan says something about the next one.
const MEASURED: Duration = Duration::from_secs(600);

/// When the last scan of ours ended and how long it took.
static LAST_SCAN: Mutex<Option<(Instant, Duration, bool)>> = Mutex::new(None);

/// How long to wait before asking for a scan again when NetworkManager has
/// refused one. It does not say when it would allow the next.
const REFUSED: Duration = Duration::from_secs(2);

/// How long to wait for the previous network to be back.
const RETURN_BOUND: Duration = Duration::from_secs(20);

/// The path D-Bus calls use for "none".
const NONE: &str = "/";

/// One owner from the first scan through restoration of the saved network.
/// Otherwise a second send can accidentally remember the first hotspot as home.
static RADIO: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// How many joins have this computer off its own network.
static JOINS: LazyLock<watch::Sender<usize>> = LazyLock::new(|| watch::Sender::new(0));

/// Held from before the computer leaves its network until it is back.
#[derive(Debug)]
struct Away;

impl Away {
    fn new() -> Self {
        JOINS.send_modify(|joins| *joins += 1);
        Self
    }
}

impl Drop for Away {
    fn drop(&mut self) {
        JOINS.send_modify(|joins| *joins -= 1);
    }
}

/// Wait until no join has this computer off its own network. Anything else that
/// wants the adapter would otherwise hold up its return.
pub async fn own_network() {
    // The sender is static, so this cannot fail.
    if let Err(e) = JOINS.subscribe().wait_for(|joins| *joins == 0).await {
        debug!("Bandwidth upgrade: {e}");
    }
}

/// A network we joined, and the way back.
#[derive(Debug)]
pub struct JoinedAp {
    /// NetworkManager ends the join when this closes.
    bus: Connection,
    adapter: Adapter,
    active: OwnedObjectPath,
    away: Away,
    radio: tokio::sync::MutexGuard<'static, ()>,
}

/// A Wi-Fi adapter and the saved network it was on.
#[derive(Debug, Clone)]
struct Adapter {
    interface: String,
    device: OwnedObjectPath,
    before: Option<OwnedObjectPath>,
}

async fn proxy<'a>(
    bus: &Connection,
    path: &'a str,
    interface: &'static str,
) -> zbus::Result<Proxy<'a>> {
    zbus::proxy::Builder::new(bus)
        .destination(SERVICE)
        .path(path)
        .interface(interface)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

fn some_path(path: OwnedObjectPath) -> Option<OwnedObjectPath> {
    (path.as_str() != NONE).then_some(path)
}

/// The adapter to join with. One that is not in use comes first: the computer
/// then stays on its own network as well.
async fn find_adapter(bus: &Connection) -> Result<Adapter, anyhow::Error> {
    let root = proxy(bus, ROOT, SERVICE).await?;
    let devices: Vec<OwnedObjectPath> = root.call("GetDevices", &()).await?;
    let mut in_use = None;
    for path in devices {
        let device = proxy(bus, path.as_str(), DEVICE).await?;
        if device.get_property::<u32>("DeviceType").await? != DEVICE_WIFI
            || device.get_property::<u32>("State").await? < DEVICE_DISCONNECTED
        {
            continue;
        }
        let interface = device.get_property("Interface").await?;
        let active: OwnedObjectPath = device.get_property("ActiveConnection").await?;
        let Some(active) = some_path(active) else {
            return Ok(Adapter {
                interface,
                device: path,
                before: None,
            });
        };
        let active = proxy(bus, active.as_str(), ACTIVE).await?;
        let before = active.get_property("Connection").await?;
        in_use.get_or_insert(Adapter {
            interface,
            device: path,
            before: some_path(before),
        });
    }
    in_use.ok_or_else(|| anyhow!("NetworkManager has no Wi-Fi adapter to use"))
}

/// Whether this computer can join a phone's hotspot at all: NetworkManager is
/// running and has a Wi-Fi adapter that is switched on.
pub async fn can_join() -> bool {
    if super::airdrop_active() || RADIO.try_lock().is_err() {
        return false;
    }
    let found = async { find_adapter(&Connection::system().await?).await };
    match found.await {
        Ok(_) => true,
        Err(e) => {
            debug!("Bandwidth upgrade: cannot join a phone's hotspot: {e:#}");
            false
        }
    }
}

type Settings<'a> = HashMap<&'a str, HashMap<&'a str, Variant<'a>>>;

/// NetworkManager's name for the band of `mhz`, and the channel in it.
fn band_and_channel(mhz: u32) -> Option<(&'static str, u32)> {
    match mhz {
        2412..=2472 if (mhz - 2407).is_multiple_of(5) => Some(("bg", (mhz - 2407) / 5)),
        5160..=5885 if mhz.is_multiple_of(5) => Some(("a", (mhz - 5000) / 5)),
        _ => None,
    }
}

fn settings<'a>(ssid: &'a str, password: &'a str, mhz: Option<u32>) -> Settings<'a> {
    let mut settings = HashMap::from([
        (
            "connection",
            HashMap::from([
                ("id", Variant::from("Quick Share direct link")),
                ("type", Variant::from("802-11-wireless")),
                ("autoconnect", Variant::from(false)),
            ]),
        ),
        (
            "802-11-wireless",
            HashMap::from([
                ("ssid", Variant::from(ssid.as_bytes())),
                // Power saving off (NM_SETTING_WIRELESS_POWERSAVE_DISABLE).
                ("powersave", Variant::from(2u32)),
            ]),
        ),
        (
            "802-11-wireless-security",
            HashMap::from([
                ("key-mgmt", Variant::from("wpa-psk")),
                ("proto", Variant::from(vec!["rsn"])),
                ("pairwise", Variant::from(vec!["ccmp"])),
                ("psk", Variant::from(password)),
            ]),
        ),
        (
            "ipv4",
            HashMap::from([
                ("method", Variant::from("auto")),
                ("may-fail", Variant::from(false)),
                // The phone's network leads nowhere, so a computer that is also
                // on a cable keeps its route and its name servers.
                ("never-default", Variant::from(true)),
                ("ignore-auto-routes", Variant::from(true)),
                ("ignore-auto-dns", Variant::from(true)),
                ("dhcp-send-hostname", Variant::from(false)),
            ]),
        ),
        (
            "ipv6",
            HashMap::from([("method", Variant::from("disabled"))]),
        ),
    ]);
    // Constrain association. RequestScan itself only takes SSIDs.
    if let (Some((band, channel)), Some(wireless)) = (
        mhz.and_then(band_and_channel),
        settings.get_mut("802-11-wireless"),
    ) {
        wireless.insert("band", Variant::from(band));
        wireless.insert("channel", Variant::from(channel));
    }
    // A profile only its owner sees is one every desktop user may add; a
    // system-wide one takes an administrator on many distributions.
    if let (Ok(user), Some(connection)) = (std::env::var("USER"), settings.get_mut("connection")) {
        let owner = vec![format!("user:{user}:")];
        connection.insert("permissions", Variant::from(owner));
    }
    settings
}

/// NetworkManager's LastSeen is in whole CLOCK_BOOTTIME seconds. Linux
/// includes suspended time in /proc/uptime, just as that clock does.
fn observation_age(last_seen: i32, now: Duration, fresh: Duration) -> Option<Duration> {
    let age = now.checked_sub(Duration::from_secs(u64::try_from(last_seen).ok()?))?;
    (age < fresh).then_some(age)
}

async fn visible(
    bus: &Connection,
    wireless: &Proxy<'_>,
    ssid: &str,
    mhz: Option<u32>,
    fresh: Duration,
) -> zbus::Result<Option<(OwnedObjectPath, Duration)>> {
    let points: Vec<OwnedObjectPath> = wireless.call("GetAllAccessPoints", &()).await?;
    for path in points {
        let point = proxy(bus, path.as_str(), ACCESS_POINT).await?;
        if point.get_property::<Vec<u8>>("Ssid").await.ok().as_deref() != Some(ssid.as_bytes()) {
            continue;
        }
        if let Some(freq) = mhz.filter(|f| band_and_channel(*f).is_some()) {
            if point.get_property::<u32>("Frequency").await.ok() != Some(freq) {
                continue;
            }
        }
        let Ok(last) = point.get_property::<i32>("LastSeen").await else {
            continue;
        };
        let now = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
            .and_then(|n| Duration::try_from_secs_f64(n).ok());
        if let Some(age) = now.and_then(|now| observation_age(last, now, fresh)) {
            return Ok(Some((path, age)));
        }
    }
    Ok(None)
}

/// Whether AirDrop's radio is on. The adapter then divides its time, and scans
/// that take 5 seconds without it take 16.
pub(super) fn sharing_with_airdrop() -> bool {
    const IFF_UP: u32 = 1;
    std::fs::read_to_string("/sys/class/net/awdl0/flags")
        .ok()
        .and_then(|flags| u32::from_str_radix(flags.trim().trim_start_matches("0x"), 16).ok())
        .is_some_and(|flags| flags & IFF_UP != 0)
}

fn note_scan(took: Duration, awdl: bool) {
    if let Ok(mut last) = LAST_SCAN.lock() {
        *last = Some((Instant::now(), took, awdl));
    }
}

pub(super) fn last_scan(awdl: bool) -> Option<Duration> {
    let (at, took, sharing) = (*LAST_SCAN.lock().ok()?)?;
    (at.elapsed() < MEASURED && sharing == awdl).then_some(took)
}

/// Keep the negotiated hotspot fresh across a long consent dialog. If
/// the optional helper is unavailable or the phone has not started its AP
/// after several probes, use NetworkManager's normal full scan.
async fn channel_scan(interface: &str, mhz: u32) -> bool {
    const HELPER: &str = "/usr/lib/polydrop/polydrop-channel-scan";
    const POLICY: &str = "/usr/share/polkit-1/actions/io.github.v4sj4n.PolyDrop.ChannelScan.policy";
    if !std::path::Path::new(HELPER).is_file() || !std::path::Path::new(POLICY).is_file() {
        return false;
    }
    use std::process::Stdio;
    let mut cmd = tokio::process::Command::new("/usr/bin/pkexec");
    cmd.args([
        "--disable-internal-agent",
        HELPER,
        interface,
        &mhz.to_string(),
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    matches!(tokio::time::timeout(Duration::from_millis(1300), cmd.status()).await, Ok(Ok(exit)) if exit.success())
}

async fn scan_complete(
    wireless: &Proxy<'_>,
    before: i64,
    changes: &mut zbus::proxy::SignalStream<'_>,
) -> Result<(), anyhow::Error> {
    while changes.next().await.is_some() {
        if wireless.get_property::<i64>("LastScan").await? != before {
            return Ok(());
        }
    }
    Err(anyhow!("NetworkManager went away"))
}

/// Scan until `ssid` has turned up and `accepted` has fired, and return its
/// access point while the scan that saw it is still fresh.
async fn find_network(
    bus: &Connection,
    adapter: &Adapter,
    ssid: &str,
    mhz: Option<u32>,
    accepted: &CancellationToken,
) -> Result<OwnedObjectPath, anyhow::Error> {
    let device = &adapter.device;
    let wireless = proxy(bus, device.as_str(), WIRELESS).await?;
    // Listening before the first scan, so no end of one is missed.
    let properties = proxy(bus, device.as_str(), PROPERTIES).await?;
    let mut changes = properties.receive_signal("PropertiesChanged").await?;
    let options = HashMap::from([("ssids", Variant::from(vec![ssid.as_bytes().to_vec()]))]);
    let started = Instant::now();
    let mut requests = 0u32;
    let mut refused_count = 0u32;
    let mut completions = 0u32;
    let mut fresh = FRESH;

    let mut quick = mhz.filter(|freq| band_and_channel(*freq).is_some());
    let mut attempts = 0;
    let mut refreshed = false;
    let mut scanned = None;
    loop {
        let before: i64 = wireless.get_property("LastScan").await?;
        if let Some((point, age)) = visible(bus, &wireless, ssid, mhz, fresh).await? {
            let observed = Instant::now();
            accepted.cancelled().await;
            let lifetime = if quick.is_some() {
                Duration::from_secs(3)
            } else {
                fresh
            };
            let refresh = quick.is_some()
                && !refreshed
                && scanned.is_some_and(|at: Instant| at.elapsed() > Duration::from_millis(500));
            if !refresh && age + observed.elapsed() < lifetime {
                return Ok(point);
            }
            // Refresh after a long wait without continuous background scans.
            if !refreshed {
                attempts = 0;
                refreshed = true;
            }
            fresh = Duration::from_secs(3);
        }
        if let Some(freq) = quick {
            if attempts < 3 {
                if attempts > 0 {
                    tokio::time::sleep(Duration::from_millis(260)).await;
                }
                attempts += 1;
                let asked = Instant::now();
                if channel_scan(&adapter.interface, freq).await {
                    if let Ok(result) = tokio::time::timeout(
                        Duration::from_millis(800),
                        scan_complete(&wireless, before, &mut changes),
                    )
                    .await
                    {
                        result?;
                        scanned = Some(Instant::now());
                        debug!(
                            "Bandwidth upgrade: single-channel scan in {} ms",
                            asked.elapsed().as_millis()
                        );
                        continue;
                    }
                }
            }
            quick = None;
        }
        fresh = FRESH;
        let awdl = sharing_with_airdrop();
        let asked = Instant::now();
        requests += 1;
        // Refused while another scan is running, which is just as good.
        let refused = wireless
            .call::<_, _, ()>("RequestScan", &(&options,))
            .await
            .is_err();
        if refused {
            refused_count += 1;
        }
        debug!(
            "Bandwidth upgrade: scan request #{requests} {} at {} ms (completions={completions}, refused={refused_count})",
            if refused { "refused" } else { "accepted" },
            started.elapsed().as_millis(),
        );
        let ended = tokio::select! {
            ended = scan_complete(&wireless, before, &mut changes) => { ended?; true },
            _ = tokio::time::sleep(REFUSED), if refused => false,
        };
        if ended {
            completions += 1;
            if !refused {
                // LastSeen is rounded to seconds and may describe the
                // beginning of a long sweep. Only extend freshness for the
                // sweep we requested, never for a refused scan or old cache.
                let took = asked.elapsed();
                fresh = FRESH.max(took.min(SEARCH_BOUND) + Duration::from_secs(1));
                note_scan(took, awdl);
            }
            debug!(
                "Bandwidth upgrade: scan #{completions} finished in {} ms",
                asked.elapsed().as_millis()
            );
        }
    }
}

/// Start joining, and say which activation it is.
async fn activate(
    bus: &Connection,
    device: &OwnedObjectPath,
    point: &OwnedObjectPath,
    settings: &Settings<'_>,
) -> Result<OwnedObjectPath, anyhow::Error> {
    let options = HashMap::from([
        ("persist", Variant::from("volatile")),
        ("bind-activation", Variant::from("dbus-client")),
    ]);
    let root = proxy(bus, ROOT, SERVICE).await?;
    let (_, active, _): (
        OwnedObjectPath,
        OwnedObjectPath,
        HashMap<String, OwnedVariant>,
    ) = root
        .call(
            "AddAndActivateConnection2",
            &(settings, device, point, options),
        )
        .await
        .context("NetworkManager refused the connection")?;
    Ok(active)
}

/// Wait until the activation has an address, or has failed.
async fn activated(bus: &Connection, active: &OwnedObjectPath) -> Result<(), anyhow::Error> {
    let proxy = proxy(bus, active.as_str(), ACTIVE).await?;
    // Listening before the first look, so no change falls in between.
    let mut changes = proxy.receive_signal("StateChanged").await?;
    let mut state = proxy
        .get_property::<u32>("State")
        .await
        .context("the connection ended at once")?;
    loop {
        if state == ACTIVE_ACTIVATED {
            return Ok(());
        }
        if state >= ACTIVE_DEACTIVATING {
            return Err(anyhow!("the connection failed"));
        }
        let change = changes
            .next()
            .await
            .ok_or_else(|| anyhow!("NetworkManager went away"))?;
        state = change.body().deserialize::<(u32, u32)>()?.0;
    }
}

/// Connect to `ssid` once it is in sight and `accepted` has fired. Anything but
/// success leaves the computer on the network it was on, and it does not leave
/// that one at all for a network that never turns up.
pub async fn join(
    ssid: &str,
    password: &str,
    mhz: Option<u32>,
    accepted: CancellationToken,
    cancel: CancellationToken,
) -> Result<JoinedAp, anyhow::Error> {
    let radio = RADIO
        .try_lock()
        .map_err(|_| anyhow!("another hotspot is in use"))?;
    if super::airdrop_active() {
        return Err(anyhow!("AirDrop is using Wi-Fi"));
    }
    // A connection of our own, because its end is what ends the join.
    let bus = Connection::system().await?;
    let adapter = find_adapter(&bus).await?;
    let settings = settings(ssid, password, mhz);

    let join_started = Instant::now();
    let overdue = async {
        accepted.cancelled().await;
        tokio::time::sleep(SEARCH_BOUND).await;
    };
    let point = tokio::select! {
        point = find_network(&bus, &adapter, ssid, mhz, &accepted) => point?,
        _ = overdue => return Err(anyhow!("peer hotspot did not turn up in a scan")),
        _ = cancel.cancelled() => return Err(anyhow!("the join was cancelled")),
    };
    debug!(
        "Bandwidth upgrade: peer hotspot visible after {} ms",
        join_started.elapsed().as_millis()
    );

    if cancel.is_cancelled() || super::airdrop_active() {
        return Err(anyhow!("the Wi-Fi adapter is no longer available"));
    }
    let away = Away::new();
    let assoc_started = Instant::now();
    let connected = async {
        for left in (0..JOIN_TRIES).rev() {
            let attempt = async {
                let active = activate(&bus, &adapter.device, &point, &settings).await?;
                activated(&bus, &active).await?;
                Ok(active)
            };
            match tokio::time::timeout(JOIN_BOUND, attempt).await {
                Ok(result) => return result,
                Err(_) if left > 0 => {
                    info!("Bandwidth upgrade: no address from the hotspot, joining it again")
                }
                Err(_) => {}
            }
        }
        Err(anyhow!("could not join peer hotspot in time"))
    };
    let outcome = tokio::select! {
        r = connected => r,
        _ = cancel.cancelled() => Err(anyhow!("the join was cancelled")),
    };
    match outcome {
        Ok(active) => {
            debug!(
                "Bandwidth upgrade: hotspot associated and addressed in {} ms",
                assoc_started.elapsed().as_millis()
            );
            Ok(JoinedAp {
                bus,
                adapter,
                active,
                away,
                radio,
            })
        }
        Err(e) => {
            go_back(&bus, &adapter).await;
            Err(e)
        }
    }
}

/// Leave the phone's network and return to the one before it.
pub async fn wifi_disconnect(joined: JoinedAp) {
    let JoinedAp {
        bus,
        adapter,
        active,
        away,
        radio: _radio,
    } = joined;
    let current = async {
        let device = proxy(&bus, adapter.device.as_str(), DEVICE).await?;
        device
            .get_property::<OwnedObjectPath>("ActiveConnection")
            .await
    };
    match current.await {
        // The user, or NetworkManager itself, has already moved on.
        Ok(now) if now != active && now.as_str() != NONE => {
            debug!("Bandwidth upgrade: already off the phone's network");
        }
        _ => go_back(&bus, &adapter).await,
    }
    drop(away);
}

/// Return to the network the adapter was on, and wait until it is back. Closing
/// `bus` afterwards ends a join that nothing has replaced.
async fn go_back(bus: &Connection, adapter: &Adapter) {
    let Some(before) = &adapter.before else {
        return;
    };
    let back = async {
        let root = proxy(bus, ROOT, SERVICE).await?;
        let none = OwnedObjectPath::try_from(NONE)?;
        let active: OwnedObjectPath = root
            .call("ActivateConnection", &(before, &adapter.device, &none))
            .await?;
        tokio::time::timeout(RETURN_BOUND, activated(bus, &active)).await?
    };
    match back.await {
        Ok(()) => info!("Bandwidth upgrade: back on the previous network"),
        // NetworkManager connects to a saved network by itself once ours ends.
        Err(e) => warn!("Bandwidth upgrade: could not return to the previous network: {e:#}"),
    }
}

fn peer_on_link(local: Ipv4Addr, mask: Ipv4Addr, peer: Ipv4Addr) -> bool {
    let mask = u32::from(mask);
    let network = u32::from(local) & mask;
    let addr = u32::from(peer);
    mask != 0
        && local != peer
        && addr & mask == network
        && addr != network
        && addr != (network | !mask)
}

impl JoinedAp {
    /// Never resolve a peer-supplied hostname or send the introduction via
    /// another adapter, even when two networks use the same private subnet.
    pub(super) fn socket_for(
        &self,
        gateway: Ipv4Addr,
    ) -> Result<tokio::net::TcpSocket, anyhow::Error> {
        let name = &self.adapter.interface;
        let interfaces = if_addrs::get_if_addrs()?;
        if interfaces.iter().any(|i| i.ip() == gateway) {
            return Err(anyhow!("hotspot gateway is a local address"));
        }
        let local = interfaces
            .iter()
            .find_map(|i| match &i.addr {
                if_addrs::IfAddr::V4(v4)
                    if i.name == *name && peer_on_link(v4.ip, v4.netmask, gateway) =>
                {
                    Some(v4.ip)
                }
                _ => None,
            })
            .ok_or_else(|| anyhow!("hotspot gateway is not on the joined interface"))?;
        let socket = tokio::net::TcpSocket::new_v4()?;
        socket2::SockRef::from(&socket).bind_device(Some(name.as_bytes()))?;
        socket.bind((local, 0).into())?;
        Ok(socket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_join_never_takes_over_the_computers_routes() {
        let settings = settings("DIRECT-xy", "secret12", Some(5180));
        assert_eq!(settings["ipv4"]["never-default"], Variant::from(true));
        assert_eq!(settings["connection"]["autoconnect"], Variant::from(false));
        assert_eq!(
            settings["802-11-wireless"]["ssid"],
            Variant::from("DIRECT-xy".as_bytes())
        );
        assert_eq!(settings["802-11-wireless"]["channel"], Variant::from(36u32));
    }

    #[test]
    fn a_frequency_becomes_a_band_and_a_channel() {
        assert_eq!(band_and_channel(2412), Some(("bg", 1)));
        assert_eq!(band_and_channel(5745), Some(("a", 149)));
        // The field may also hold a band, or -1; and 6 GHz is not "a".
        assert_eq!(band_and_channel(5), None);
        assert_eq!(band_and_channel(6115), None);
    }

    #[test]
    fn the_empty_path_is_no_network() {
        let path = |p: &str| OwnedObjectPath::try_from(p).unwrap();
        assert_eq!(some_path(path("/")), None);
        assert_eq!(some_path(path("/a/1")), Some(path("/a/1")));
    }

    #[test]
    fn stale_and_unknown_access_points_do_not_skip_scanning() {
        let now = Duration::from_millis(123_250);
        assert_eq!(
            observation_age(123, now, FRESH),
            Some(Duration::from_millis(250))
        );
        assert_eq!(observation_age(119, now, FRESH), None);
        assert_eq!(observation_age(-1, now, FRESH), None);
        assert_eq!(observation_age(124, now, FRESH), None);
        let sweep = Duration::from_secs(18);
        assert!(observation_age(106, now, FRESH).is_none());
        assert!(observation_age(106, now, sweep).is_some());
        assert!(observation_age(105, now, sweep).is_none());
    }

    #[test]
    fn gateway_must_be_a_peer_on_the_actual_subnet() {
        let local = Ipv4Addr::new(192, 168, 49, 10);
        let mask = Ipv4Addr::new(255, 255, 255, 240);
        let allowed = |last| peer_on_link(local, mask, Ipv4Addr::new(192, 168, 49, last));
        assert!(allowed(1));
        for byte in [0, 10, 15, 16, 255] {
            assert!(!allowed(byte));
        }
    }
}
