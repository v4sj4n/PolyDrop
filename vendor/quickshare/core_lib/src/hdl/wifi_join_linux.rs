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
use std::net::{IpAddr, Ipv4Addr};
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

/// How long associating and getting an address may take. A phone that refuses
/// us says so; one that has gone out of range does not.
const JOIN_BOUND: Duration = Duration::from_secs(10);

/// How long a scan stays good enough to join from. The supplicant connects
/// straight from one that is under 5 seconds old, and scans again otherwise.
const FRESH: Duration = Duration::from_secs(4);

/// A scan that takes longer than this makes the shared network the faster way.
/// They take 3 to 5 seconds; a stalled one, 16 and more.
const SLOW_SCAN: Duration = Duration::from_secs(8);

/// How long a measured scan says something about the next one.
const MEASURED: Duration = Duration::from_secs(600);

/// When the last scan of ours ended and how long it took.
static LAST_SCAN: Mutex<Option<(Instant, Duration)>> = Mutex::new(None);

/// How long to wait before asking for a scan again when NetworkManager has
/// refused one. It does not say when it would allow the next.
const REFUSED: Duration = Duration::from_secs(2);

/// How long to wait for the previous network to be back.
const RETURN_BOUND: Duration = Duration::from_secs(20);

/// The path D-Bus calls use for "none".
const NONE: &str = "/";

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
}

/// A Wi-Fi adapter and the saved network it was on.
#[derive(Debug, Clone)]
struct Adapter {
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
        let active: OwnedObjectPath = device.get_property("ActiveConnection").await?;
        let Some(active) = some_path(active) else {
            return Ok(Adapter {
                device: path,
                before: None,
            });
        };
        let active = proxy(bus, active.as_str(), ACTIVE).await?;
        let before = active.get_property("Connection").await?;
        in_use.get_or_insert(Adapter {
            device: path,
            before: some_path(before),
        });
    }
    in_use.ok_or_else(|| anyhow!("NetworkManager has no Wi-Fi adapter to use"))
}

/// Whether this computer can join a phone's hotspot at all: NetworkManager is
/// running and has a Wi-Fi adapter that is switched on.
pub async fn can_join() -> bool {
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
        2412..=2472 => Some(("bg", (mhz - 2407) / 5)),
        5160..=5885 => Some(("a", (mhz - 5000) / 5)),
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
                // Asks for the network by name, should the supplicant scan
                // once more after all.
                ("hidden", Variant::from(true)),
                // Power saving off (NM_SETTING_WIRELESS_POWERSAVE_DISABLE).
                ("powersave", Variant::from(2u32)),
            ]),
        ),
        (
            "802-11-wireless-security",
            HashMap::from([
                ("key-mgmt", Variant::from("wpa-psk")),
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
                ("ignore-auto-dns", Variant::from(true)),
                ("dhcp-send-hostname", Variant::from(false)),
            ]),
        ),
        (
            "ipv6",
            HashMap::from([("method", Variant::from("disabled"))]),
        ),
    ]);
    // Knowing the channel spares the adapter a scan of all the others.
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

/// The access point called `ssid` in the adapter's current list.
async fn visible(
    bus: &Connection,
    wireless: &Proxy<'_>,
    ssid: &str,
) -> zbus::Result<Option<OwnedObjectPath>> {
    let points: Vec<OwnedObjectPath> = wireless.call("GetAllAccessPoints", &()).await?;
    for path in points {
        let point = proxy(bus, path.as_str(), ACCESS_POINT).await?;
        // One can disappear between the list and the look.
        match point.get_property::<Vec<u8>>("Ssid").await {
            Ok(name) if name == ssid.as_bytes() => return Ok(Some(path)),
            _ => {}
        }
    }
    Ok(None)
}

/// Whether AirDrop's radio is on. The adapter then divides its time, and scans
/// that take 5 seconds without it take 16.
fn sharing_with_airdrop() -> bool {
    const IFF_UP: u32 = 1;
    std::fs::read_to_string("/sys/class/net/awdl0/flags")
        .ok()
        .and_then(|flags| u32::from_str_radix(flags.trim().trim_start_matches("0x"), 16).ok())
        .is_some_and(|flags| flags & IFF_UP != 0)
}

fn note_scan(took: Duration) {
    // Says nothing about the scans once AirDrop is off again.
    if sharing_with_airdrop() {
        return;
    }
    if let Ok(mut last) = LAST_SCAN.lock() {
        *last = Some((Instant::now(), took));
    }
}

fn last_scan() -> Option<Duration> {
    let (at, took) = (*LAST_SCAN.lock().ok()?)?;
    (at.elapsed() < MEASURED).then_some(took)
}

/// Whether finding a phone's hotspot would take longer than it saves.
pub fn scans_are_slow() -> bool {
    sharing_with_airdrop() || last_scan().is_some_and(|took| took > SLOW_SCAN)
}

/// Find out ahead of a send how long this computer's scans take, unless that is
/// known. The computer stays on its network.
pub async fn measure_scan() {
    if last_scan().is_some() || sharing_with_airdrop() {
        return;
    }
    let measured = async {
        let bus = Connection::system().await?;
        let adapter = find_adapter(&bus).await?;
        let wireless = proxy(&bus, adapter.device.as_str(), WIRELESS).await?;
        let properties = proxy(&bus, adapter.device.as_str(), PROPERTIES).await?;
        let mut changes = properties.receive_signal("PropertiesChanged").await?;
        let before: i64 = wireless.get_property("LastScan").await?;
        let asked = Instant::now();
        let options: HashMap<&str, Variant<'_>> = HashMap::new();
        let () = wireless.call("RequestScan", &(&options,)).await?;
        while changes.next().await.is_some() {
            if wireless.get_property::<i64>("LastScan").await? != before {
                note_scan(asked.elapsed());
                break;
            }
        }
        Ok::<_, anyhow::Error>(asked.elapsed())
    };
    match measured.await {
        Ok(took) => debug!("Direct link: a scan takes {:.1} s", took.as_secs_f32()),
        Err(e) => debug!("Direct link: could not time a scan: {e:#}"),
    }
}

/// Scan until `ssid` has turned up and `accepted` has fired, and return its
/// access point while the scan that saw it is still fresh.
async fn find_network(
    bus: &Connection,
    device: &OwnedObjectPath,
    ssid: &str,
    accepted: &CancellationToken,
) -> Result<OwnedObjectPath, anyhow::Error> {
    let wireless = proxy(bus, device.as_str(), WIRELESS).await?;
    // Listening before the first scan, so no end of one is missed.
    let properties = proxy(bus, device.as_str(), PROPERTIES).await?;
    let mut changes = properties.receive_signal("PropertiesChanged").await?;
    let options = HashMap::from([("ssids", Variant::from(vec![ssid.as_bytes().to_vec()]))]);
    let mut seen: Option<(Instant, OwnedObjectPath)> = None;

    loop {
        let before: i64 = wireless.get_property("LastScan").await?;
        let asked = Instant::now();
        // Refused while another scan is running, which is just as good.
        let refused = wireless
            .call::<_, _, ()>("RequestScan", &(&options,))
            .await
            .is_err();
        let scanned = async {
            while let Some(_change) = changes.next().await {
                if wireless.get_property::<i64>("LastScan").await? != before {
                    return Ok(true);
                }
            }
            Err(anyhow!("NetworkManager went away"))
        };
        let ended = tokio::select! {
            ended = scanned => ended?,
            _ = tokio::time::sleep(REFUSED), if refused => false,
            _ = accepted.cancelled(), if seen.is_some() => false,
        };
        if ended {
            note_scan(asked.elapsed());
            seen = visible(bus, &wireless, ssid)
                .await?
                .map(|point| (Instant::now(), point));
            debug!(
                "Bandwidth upgrade: a scan of {:.1} s {} {ssid}",
                asked.elapsed().as_secs_f32(),
                if seen.is_some() {
                    "found"
                } else {
                    "did not find"
                }
            );
        }
        if accepted.is_cancelled() {
            // Stale ones are dropped, so the wait above is for the scan alone.
            if let Some((_, point)) = seen.take().filter(|(at, _)| at.elapsed() < FRESH) {
                return Ok(point);
            }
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
    // A connection of our own, because its end is what ends the join.
    let bus = Connection::system().await?;
    let adapter = find_adapter(&bus).await?;
    let settings = settings(ssid, password, mhz);

    let overdue = async {
        accepted.cancelled().await;
        tokio::time::sleep(SEARCH_BOUND).await;
    };
    let point = tokio::select! {
        point = find_network(&bus, &adapter.device, ssid, &accepted) => point?,
        _ = overdue => return Err(anyhow!("{ssid} did not turn up in a scan")),
        _ = cancel.cancelled() => return Err(anyhow!("the join was cancelled")),
    };

    let away = Away::new();
    let connected = async {
        let active = activate(&bus, &adapter.device, &point, &settings).await?;
        activated(&bus, &active).await?;
        Ok(active)
    };
    let outcome = tokio::select! {
        r = tokio::time::timeout(JOIN_BOUND, connected) => {
            r.unwrap_or_else(|_| Err(anyhow!("could not join {ssid} in time")))
        }
        _ = cancel.cancelled() => Err(anyhow!("the join was cancelled")),
    };
    match outcome {
        Ok(active) => Ok(JoinedAp {
            bus,
            adapter,
            active,
            away,
        }),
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

/// Whether an interface holds an address on the same /24 as `gateway`. The join
/// has waited for the address already, so there is nothing left to wait for.
pub async fn wait_for_route(gateway: Ipv4Addr) -> bool {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .iter()
        .any(|i| matches!(i.ip(), IpAddr::V4(ip) if ip.octets()[..3] == gateway.octets()[..3]))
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
}
