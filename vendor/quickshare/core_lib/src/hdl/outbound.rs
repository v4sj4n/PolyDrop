use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

use anyhow::anyhow;
use bytes::Bytes;
use hmac::{Hmac, KeyInit, Mac};
use p256::ecdh::diffie_hellman;
use p256::ecdsa::SigningKey;
use p256::elliptic_curve::sec1::{FromSec1Point, ToSec1Point};
use p256::{PublicKey, Sec1Point};
use prost::Message;
use rand::RngExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256, Sha512};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::broadcast::{Receiver, Sender};
use ts_rs::TS;

use super::info::{InternalFileInfo, TransferMetadata};
use super::{InnerState, State};
use crate::channel::{ChannelAction, ChannelDirection, ChannelMessage};
use crate::location_nearby_connections::bandwidth_upgrade_negotiation_frame::upgrade_path_info::Medium;
use crate::location_nearby_connections::connection_response_frame::ResponseStatus;
use crate::location_nearby_connections::payload_transfer_frame::{
    payload_header, PacketType, PayloadChunk, PayloadHeader,
};
use crate::location_nearby_connections::{OfflineFrame, PayloadTransferFrame};
use crate::securegcm::ukey2_alert::AlertType;
use crate::securegcm::ukey2_client_init::CipherCommitment;
use crate::securegcm::{
    ukey2_message, DeviceToDeviceMessage, Ukey2Alert, Ukey2ClientFinished, Ukey2ClientInit,
    Ukey2HandshakeCipher, Ukey2Message, Ukey2ServerInit,
};
use crate::securemessage::{
    EcP256PublicKey, GenericPublicKey, HeaderAndBody, PublicKeyType, SecureMessage,
};
use crate::sharing_nearby::{
    file_metadata, paired_key_result_frame, text_metadata, FileMetadata, IntroductionFrame,
    TextMetadata,
};
use crate::utils::{
    decode_point, derive_d2d_keys, encode_point, gen_ecdsa_keypair, gen_random,
    to_four_digit_string, D2DKeys, DeviceType, RemoteDeviceInfo,
};
use crate::{location_nearby_connections, sharing_nearby};

type HmacSha256 = Hmac<Sha256>;

const SANE_FRAME_LENGTH: i32 = 5 * 1024 * 1024;
/// How long to wait, once everything is sent, for the receiver to hang up.
///
/// The receiver ends the session itself once it has written every payload.
/// Hanging up first races that: our DISCONNECTION lands while the peer is still
/// finishing the last file, and Windows Quick Share then reports "Can't complete
/// transfer" for a transfer that arrived intact. We only send it ourselves if
/// the peer has not closed within this long.
///
/// This bound stands in for the confirmation a receiver that lost the data
/// never sends: the hang-up is the event, and this is how a send it never
/// comes for ends as Disconnected instead of staying open and blocking every
/// later send to that peer. Phones hang up within a second of the last byte.
const PEER_HANG_UP_GRACE: Duration = Duration::from_secs(15);

/// How long the peer has to offer its hotspot once a file is on its way over
/// BLE. It says nothing when it will not.
#[cfg(all(
    feature = "experimental",
    any(target_os = "windows", target_os = "linux")
))]
const HOTSPOT_OFFER_BOUND: Duration = Duration::from_secs(20);

/// Whether to pursue the send-side WiFi upgrade: joining the hotspot the phone
/// brings up when we are sending to it and its WiFi is off.
///
/// On by default - it is the whole point of the feature, and BLE at ~20 KB/s is
/// not a transport anyone wants for a real file. `RQS_NO_SEND_WIFI_UPGRADE`
/// forces the BLE-only path, which is worth having while the WiFi-Direct
/// association timing is still being characterised: it is the difference
/// between a slow transfer and no transfer if a phone behaves unexpectedly.
///
/// This gates the *announcement* as well as the join. If WIFI_HOTSPOT is never
/// in our supported mediums the phone never offers a path, so switching this off
/// disables the whole upgrade path rather than half of it.
/// False where the upgrade is not implemented, so the medium list stays honest:
/// only a build that can actually join a hotspot announces that it can.
pub(super) fn send_wifi_upgrade_enabled() -> bool {
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    {
        std::env::var_os("RQS_NO_SEND_WIFI_UPGRADE").is_none()
    }
    #[cfg(not(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    )))]
    {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpgradeEncryptionPolicy {
    Encrypted,
    AllowUnencryptedHotspot,
    VerifyEncryptedHotspot,
}

/// Decides whether to accept an offered upgrade path without silently
/// disabling `SecureMessage` encryption. Shared LAN upgrades never disable
/// encryption; hotspot upgrades only do so when explicitly allowed by setting.
fn upgrade_encryption_policy(
    is_lan: bool,
    peer_supports_disabling_encryption: bool,
    allow_unencrypted_hotspot: bool,
) -> UpgradeEncryptionPolicy {
    if is_lan || !peer_supports_disabling_encryption {
        UpgradeEncryptionPolicy::Encrypted
    } else if allow_unencrypted_hotspot {
        UpgradeEncryptionPolicy::AllowUnencryptedHotspot
    } else {
        UpgradeEncryptionPolicy::VerifyEncryptedHotspot
    }
}

#[cfg(all(
    feature = "experimental",
    any(target_os = "windows", target_os = "linux")
))]
fn upgrade_address(ip: std::net::Ipv4Addr, port: i32) -> Option<(std::net::Ipv4Addr, u16)> {
    let port = u16::try_from(port).ok()?;
    (port != 0
        && !ip.is_loopback()
        && !ip.is_multicast()
        && !ip.is_broadcast()
        && ip.octets()[0] != 0
        && ip.octets()[0] < 224)
        .then_some((ip, port))
}

/// Allowlisted log summary of a bandwidth upgrade frame so credentials, SSIDs,
/// gateways, PINs, and device names never reach logs.
pub(super) fn describe_bwu_frame(
    bun: &location_nearby_connections::BandwidthUpgradeNegotiationFrame,
) -> String {
    let event = bun.event_type();
    let Some(info) = &bun.upgrade_path_info else {
        return format!(
            "event={event:?} has_intro={} has_ack={}",
            bun.client_introduction.is_some(),
            bun.client_introduction_ack.is_some()
        );
    };
    let freq = info
        .wifi_hotspot_credentials
        .as_ref()
        .and_then(|c| c.frequency);
    format!(
        "event={event:?} medium={:?} freq={freq:?} has_hotspot={} has_lan={} has_wifi_direct={} disable_enc={:?} intro_ack={:?}",
        info.medium(),
        info.wifi_hotspot_credentials.is_some(),
        info.wifi_lan_socket.is_some(),
        info.wifi_direct_credentials.is_some(),
        info.supports_disabling_encryption,
        info.supports_client_introduction_ack,
    )
}

/// Everything the bandwidth upgrade does on the new socket once it is connected,
/// shared by both media that carry it: send CLIENT_INTRODUCTION, read and verify
/// CLIENT_INTRODUCTION_ACK, then hand the socket to the transport. The bytes are
/// medium-agnostic - the phone reads the same frames whether the socket reached
/// it over WIFI_HOTSPOT or WIFI_LAN - so there is exactly one copy.
///
/// Returns `Ok` only when the peer acknowledged the introduction and the socket
/// was accepted by the transport. Any earlier failure returns `Err`, leaving
/// `join_ready` false so the caller stays on BLE.
#[cfg(all(
    feature = "experimental",
    any(target_os = "windows", target_os = "linux")
))]
async fn introduce_over_upgraded_socket(
    mut socket: tokio::net::TcpStream,
    endpoint_id: String,
    unencrypted: bool,
    expect_ack: bool,
    upgrade_tx: tokio::sync::mpsc::UnboundedSender<tokio::net::TcpStream>,
) -> Result<(), anyhow::Error> {
    use crate::location_nearby_connections::bandwidth_upgrade_negotiation_frame::{
        ClientIntroduction, EventType,
    };
    use crate::location_nearby_connections::BandwidthUpgradeNegotiationFrame;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    crate::manager::tune_for_sending(&socket)?;
    let intro = location_nearby_connections::OfflineFrame {
        version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
        v1: Some(location_nearby_connections::V1Frame {
            r#type: Some(
                location_nearby_connections::v1_frame::FrameType::BandwidthUpgradeNegotiation
                    .into(),
            ),
            bandwidth_upgrade_negotiation: Some(BandwidthUpgradeNegotiationFrame {
                event_type: Some(EventType::ClientIntroduction.into()),
                client_introduction: Some(ClientIntroduction {
                    endpoint_id: Some(endpoint_id),
                    supports_disabling_encryption: Some(unencrypted),
                }),
                ..Default::default()
            }),
            ..Default::default()
        }),
    };
    let mut data = Vec::with_capacity(4 + intro.encoded_len());
    data.extend_from_slice(&(intro.encoded_len() as u32).to_be_bytes());
    intro.encode(&mut data)?;
    socket.write_all(&data).await?;
    info!("Bandwidth upgrade: sent CLIENT_INTRODUCTION");
    // Without this capability the next bytes on the new socket belong to
    // the encrypted session. Consuming them as an ACK loses a sequence.
    if expect_ack {
        let len = socket.read_u32().await?;
        if !(1..=4096).contains(&len) {
            return Err(anyhow!("invalid introduction ACK length {len}"));
        }
        let mut frame = vec![0u8; len as usize];
        socket.read_exact(&mut frame).await?;
        let ack = OfflineFrame::decode(&*frame)?;
        let event = ack.v1.as_ref()
            .filter(|v| ack.version() == location_nearby_connections::offline_frame::Version::V1
                && v.r#type() == location_nearby_connections::v1_frame::FrameType::BandwidthUpgradeNegotiation)
            .and_then(|v| v.bandwidth_upgrade_negotiation.as_ref())
            .map(|bun| bun.event_type());
        if event != Some(EventType::ClientIntroductionAck) {
            return Err(anyhow!("peer did not acknowledge the introduction"));
        }
        info!("Bandwidth upgrade: got CLIENT_INTRODUCTION_ACK");
    }

    if upgrade_tx.send(socket).is_err() {
        return Err(anyhow!("transport gone, cannot adopt the upgraded socket"));
    }
    Ok(())
}

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[ts(export)]
pub enum OutboundPayload {
    Files(Vec<String>),
    Text(String),
}

/// The mediums we tell the peer it may move the transfer onto.
#[derive(Debug, Clone, Copy)]
pub struct UpgradeOver {
    /// Its own access point, which we join.
    pub hotspot: bool,
    /// The network both are on already.
    pub lan: bool,
}

/// Generic over the transport so the handshake can be driven by a test over an
/// in-memory duplex pair, not just a real socket. In production `S` is always
/// `tokio::net::TcpStream`.
#[derive(Debug)]
pub struct OutboundRequest<S> {
    #[cfg(test)]
    pub(super) benchmark_plain_payload: bool,
    endpoint_id: [u8; 4],
    /// Write half only; reading happens in a task. See `frame_reader`.
    socket: tokio::io::WriteHalf<S>,
    /// Frames off the wire, still encrypted.
    ///
    /// Decoupling reads from writes is what lets a long send answer keepalives:
    /// the file loop can drain this between chunks instead of going silent for
    /// the whole transfer.
    frames: tokio::sync::mpsc::Receiver<crate::hdl::RawFrame>,
    pub state: InnerState,
    sender: Sender<ChannelMessage>,
    receiver: Receiver<ChannelMessage>,
    payload: OutboundPayload,
    /// Set when the peer scanned our QR code: signing the handshake with it
    /// lets the peer accept without asking. See `qr::handshake_signature`.
    qr_key: Option<SigningKey>,
    /// The UKEY2 auth key (the one the PIN comes from), which `qr_key` signs.
    auth_key: Option<Vec<u8>>,
    /// Where the upgrade listener delivers the socket the peer connected on,
    /// and the signal that the old channel has been released. Set by the BLE
    /// send path, which is the only transport that can adopt an upgraded socket
    /// and the only one slow enough to need to.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    upgrade_tx: Option<tokio::sync::mpsc::UnboundedSender<tokio::net::TcpStream>>,
    /// Carries how many bytes we have written to the transport, so it can
    /// send all of them over the old channel before moving to the new one.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    switch_tx: Option<tokio::sync::mpsc::UnboundedSender<u64>>,
    /// What the connection request and `send_supported_mediums` name.
    upgrade_over: UpgradeOver,
    /// Bytes written to the transport so far, length prefixes included.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    written: u64,
    /// Fired by the transport once the upgraded socket is spliced in. Payload
    /// must not be written between requesting the switch and this.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    switched: Option<std::sync::Arc<tokio::sync::Notify>>,
    /// When the files began to go out over the shared network, if they did.
    #[cfg(all(feature = "experimental", target_os = "linux"))]
    shared_since: Option<std::time::Instant>,
    /// True only when this send started directly over the shared LAN TCP link.
    #[cfg(all(feature = "experimental", target_os = "linux"))]
    measure_shared_speed: bool,
    /// Set once the stream has moved onto an upgraded (WiFi) socket, so the
    /// send loop stops waiting for one and proceeds.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    upgraded: bool,
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    hotspot: bool,
    /// Fixed when we start joining. Later offers must not change the mode
    /// of a socket that has already sent its CLIENT_INTRODUCTION.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    upgrade_policy: UpgradeEncryptionPolicy,
    /// A matching authenticated ACK proves the upgraded peer retained UKEY2.
    probe: Option<u32>,
    /// Only set for an explicitly permitted, negotiated hotspot.
    unencrypted: bool,
    /// The TCP introduction and Bluetooth LAST_WRITE can arrive in either order.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    join_ready: tokio_util::sync::CancellationToken,
    /// Whether an upgrade attempt is already running, so a repeated offer (or a
    /// per-file nudge) doesn't start a second one. Covers both upgrade kinds:
    /// joining the peer's AP (WIFI_HOTSPOT) and a direct LAN connect
    /// (WIFI_LAN).
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    join_started: bool,
    /// Set by the join task when the peer's AP could not be used, so the send
    /// loop can ask for the shared network instead.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    join_failed: tokio_util::sync::CancellationToken,
    /// The peer's AP, once the WIFI_HOTSPOT join has actually associated to it;
    /// written by the join task. Cleanup disconnects exactly this. It used to be
    /// a flag set when the join *started*, so a transfer that never joined
    /// anything still disconnected the PC's WiFi. The WIFI_LAN path never sets
    /// it: it opens a second TCP socket over the existing route.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    joined_ap: std::sync::Arc<std::sync::Mutex<Option<crate::hdl::JoinedAp>>>,
    /// Stops the upgrade task when the transfer ends, including the join's own
    /// thread, which aborting the task never reached.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    join_cancel: tokio_util::sync::CancellationToken,
    /// Fired when the receiver accepts. The computer does not leave its own
    /// network before that: a declined send must not cost the user anything.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    accepted: tokio_util::sync::CancellationToken,
    /// The background upgrade task, so cleanup can wait for it to stop - it has
    /// to have recorded what it joined before cleanup can undo it.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    join_handle: Option<tokio::task::JoinHandle<()>>,
    /// How much file data goes into one payload chunk.
    ///
    /// This sets how often the send loop comes up for air, because nothing else
    /// happens while a chunk is being written. At 512 KB over BLE that is ~25s
    /// at 20 KB/s - so keepalives went unanswered until the peer closed at its
    /// 30s timeout, and the cancel button did nothing for the same 25s. Over TCP
    /// a chunk is milliseconds and none of it matters.
    chunk_size: usize,
    /// Set once everything is sent: the point at which we stop waiting for the
    /// peer to hang up and do it ourselves. See `PEER_HANG_UP_GRACE`.
    hang_up_deadline: Option<tokio::time::Instant>,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send + 'static> OutboundRequest<S> {
    pub fn new(
        endpoint_id: [u8; 4],
        socket: S,
        id: String,
        sender: Sender<ChannelMessage>,
        payload: OutboundPayload,
        rdi: RemoteDeviceInfo,
    ) -> Self {
        let receiver = sender.subscribe();
        let files = match &payload {
            OutboundPayload::Files(files) => Some(files.to_owned()),
            OutboundPayload::Text(_) => None,
        };

        let (reader, writer) = tokio::io::split(socket);
        let frames = crate::hdl::spawn_frame_reader(reader, SANE_FRAME_LENGTH as usize);

        Self {
            #[cfg(test)]
            benchmark_plain_payload: false,
            endpoint_id,
            socket: writer,
            frames,
            state: InnerState {
                id,
                server_seq: 0,
                client_seq: 0,
                state: State::Initial,
                encryption_done: false,
                transfer_metadata: Some(TransferMetadata {
                    id: String::from(""),
                    source: Some(rdi),
                    files,
                    ..Default::default()
                }),
                ..Default::default()
            },
            sender,
            receiver,
            payload,
            qr_key: None,
            auth_key: None,
            upgrade_over: UpgradeOver {
                hotspot: false,
                lan: true,
            },
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            upgrade_tx: None,
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            switch_tx: None,
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            written: 0,
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            switched: None,
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            upgraded: false,
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            hotspot: false,
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            upgrade_policy: UpgradeEncryptionPolicy::Encrypted,
            probe: None,
            unencrypted: false,
            #[cfg(all(feature = "experimental", target_os = "linux"))]
            shared_since: None,
            #[cfg(all(feature = "experimental", target_os = "linux"))]
            measure_shared_speed: false,
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            join_ready: Default::default(),
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            joined_ap: std::sync::Arc::new(std::sync::Mutex::new(None)),
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            join_cancel: tokio_util::sync::CancellationToken::new(),
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            accepted: tokio_util::sync::CancellationToken::new(),
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            join_started: false,
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            join_failed: Default::default(),
            #[cfg(all(
                feature = "experimental",
                any(target_os = "windows", target_os = "linux")
            ))]
            join_handle: None,
            chunk_size: 512 * 1024,
            hang_up_deadline: None,
        }
    }

    /// Let this request upgrade off a slow transport. Only the BLE send path
    /// can adopt an upgraded socket.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    pub fn set_upgrade_sinks(
        &mut self,
        upgrade_tx: tokio::sync::mpsc::UnboundedSender<tokio::net::TcpStream>,
        switch_tx: tokio::sync::mpsc::UnboundedSender<u64>,
        switched: std::sync::Arc<tokio::sync::Notify>,
        over: UpgradeOver,
    ) {
        if send_wifi_upgrade_enabled() {
            self.upgrade_over = over;
        }
        self.upgrade_tx = Some(upgrade_tx);
        self.switch_tx = Some(switch_tx);
        self.switched = Some(switched);
    }

    /// Record whether this outbound transfer runs directly over the shared LAN
    /// so completion timing cannot mistake a BLE-only send for router speed.
    #[cfg(all(feature = "experimental", target_os = "linux"))]
    pub fn set_measure_shared_speed(&mut self, measure: bool) {
        self.measure_shared_speed = measure;
    }

    /// Use smaller payload chunks, for a transport where writing one takes long
    /// enough to matter. See `chunk_size`.
    pub fn set_chunk_size(&mut self, chunk_size: usize) {
        info!("Using {chunk_size} B payload chunks");
        self.chunk_size = chunk_size;
    }

    /// The peer scanned our QR code; sign the handshake so it accepts without
    /// asking.
    pub fn set_qr_key(&mut self, key: SigningKey) {
        info!("Peer scanned our QR code: asking it to skip its accept prompt");
        self.qr_key = Some(key);
    }

    pub async fn handle(&mut self) -> Result<(), anyhow::Error> {
        let r = self.handle_next().await;
        // Every error ends the session, a completed send included (the peer's
        // hang-up comes back as one); only now is it safe to drop the WiFi link
        // it may be running over. A send the peer never confirmed ends as
        // Disconnected and must not leave us on its hotspot either.
        #[cfg(all(
            feature = "experimental",
            any(target_os = "windows", target_os = "linux")
        ))]
        if r.is_err() {
            self.cleanup_upgrade().await;
        }
        r
    }

    async fn handle_next(&mut self) -> Result<(), anyhow::Error> {
        let hang_up_deadline = self.hang_up_deadline;
        tokio::select! {
            _ = tokio::time::sleep_until(hang_up_deadline.unwrap_or_else(tokio::time::Instant::now)),
                if hang_up_deadline.is_some() =>
            {
                // Everything went out, but the receiver never confirmed it, and
                // it always does when it has the data. Measured: an upgraded
                // send whose frames the phone discarded ended exactly here,
                // with 98304 bytes on the phone and "Finished" on our screen.
                warn!("Peer did not hang up after the transfer; it did not confirm receipt");
                self.update_state(
                    |e| {
                        e.state = State::Disconnected;
                    },
                    true,
                )
                .await;
                self.disconnection().await?;
                return Err(anyhow!(crate::errors::AppError::NotAnError));
            },
            i = self.receiver.recv() => {
                match i {
                    Ok(channel_msg) => {
                        if channel_msg.direction == ChannelDirection::LibToFront {
                            return Ok(());
                        }

                        if channel_msg.id != self.state.id {
                            return Ok(());
                        }

                        debug!("outbound: got: {:?}", channel_msg);
                        match channel_msg.action {
                            Some(ChannelAction::CancelTransfer) => {
                                self.update_state(
                                    |e| {
                                        e.state = State::Cancelled;
                                    },
                                    true,
                                ).await;
                                self.disconnection().await?;
                                return Err(anyhow!(crate::errors::AppError::NotAnError));
                            },
                            None => {
                                trace!("inbound: nothing to do")
                            },
                            _ => {}
                        }
                    }
                    Err(e) => {
                        error!("inbound: channel error: {}", e);
                    }
                }
            },
            // Both branches are channel receives, so both are cancel-safe.
            frame = self.frames.recv() => {
                match frame {
                    Some(frame_data) => self.handle_frame(frame_data?).await?,
                    // Closing the connection once everything is sent is a
                    // hang-up too, just without the DISCONNECTION frame.
                    None if hang_up_deadline.is_some() => {
                        self.peer_disconnected().await;
                        return Err(anyhow!(crate::errors::AppError::NotAnError));
                    }
                    None => return Err(anyhow!(std::io::Error::from(
                        std::io::ErrorKind::UnexpectedEof
                    ))),
                }
            }
        }

        Ok(())
    }

    /// Whether `msg` is the user pressing Cancel on this transfer.
    fn is_cancel_for_us(&self, msg: &ChannelMessage) -> bool {
        msg.direction == ChannelDirection::FrontToLib
            && msg.id == self.state.id
            && msg.action == Some(ChannelAction::CancelTransfer)
    }

    /// Cancel at the user's request: report it, hang up and undo any upgrade.
    /// Always ends the transfer, quietly unless hanging up fails.
    async fn cancel_by_user(&mut self) -> Result<(), anyhow::Error> {
        info!("Cancelling the transfer at the user's request");
        self.update_state(
            |e| {
                e.state = State::Cancelled;
            },
            true,
        )
        .await;
        self.disconnection().await?;
        #[cfg(all(
            feature = "experimental",
            any(target_os = "windows", target_os = "linux")
        ))]
        self.cleanup_upgrade().await;
        Err(anyhow!(crate::errors::AppError::NotAnError))
    }

    /// Handle any frame already waiting, without blocking.
    ///
    /// Called between file chunks. The send loop writes continuously and never
    /// reads until the whole file is done, which over TCP is invisible but over
    /// BLE means ~95s of silence for a 1.9 MB file - the peer sees no KeepAlive
    /// response and closes at its 30s timeout, capping outbound at whatever
    /// fits in 30s. Draining here keeps the connection alive without stalling
    /// the send when there is nothing to read.
    async fn service_pending_frames(&mut self) -> Result<(), anyhow::Error> {
        // Honour a cancel from the UI first.
        //
        // `handle()` watches this channel, but a send never returns to
        // `handle()` until the whole file is done - so over a slow medium the
        // cancel button did nothing for minutes. Three presses were logged
        // against a transfer that was already wedged, with no effect.
        while let Ok(channel_msg) = self.receiver.try_recv() {
            if self.is_cancel_for_us(&channel_msg) {
                return self.cancel_by_user().await;
            }
        }

        loop {
            match self.frames.try_recv() {
                // Boxed to break a type-level cycle: this calls `handle_frame`,
                // which can reach `process_consent`, which contains the send
                // loop that calls back here. At runtime the frames arriving
                // mid-send are keepalives and acks rather than consent frames,
                // so it does not actually re-enter - but the compiler cannot
                // know that and needs the indirection to size the future.
                Ok(frame_data) => Box::pin(self.handle_frame(frame_data?)).await?,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => return Ok(()),
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    return Err(anyhow!(std::io::Error::from(
                        std::io::ErrorKind::UnexpectedEof
                    )))
                }
            }
        }
    }

    /// Block until the peer sends something, then handle it.
    ///
    /// `service_pending_frames` drains what has already arrived and returns;
    /// this waits for what has not. Used while holding payload back for the
    /// medium switch, where there is a specific event we cannot proceed without
    /// and spinning on `try_recv` would burn a core waiting for it. Frames are
    /// fed by a background reader task, so awaiting here does not stop them
    /// arriving.
    ///
    /// Cancel is watched too: this wait can last as long as the peer takes to
    /// release the old channel, and the Cancel button used to do nothing for
    /// all of it.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    async fn await_next_frame(&mut self) -> Result<(), anyhow::Error> {
        loop {
            // Both branches are channel receives, so both are cancel-safe.
            tokio::select! {
                frame = self.frames.recv() => {
                    return match frame {
                        Some(frame_data) => Box::pin(self.handle_frame(frame_data?)).await,
                        None => Err(anyhow!(std::io::Error::from(
                            std::io::ErrorKind::UnexpectedEof
                        ))),
                    };
                }
                msg = self.receiver.recv() => match msg {
                    Ok(msg) if self.is_cancel_for_us(&msg) => return self.cancel_by_user().await,
                    // Anything else, including having fallen behind on the
                    // bus, leaves us waiting for the frame.
                    _ => {}
                },
            }
        }
    }

    async fn handle_frame(&mut self, frame_data: Vec<u8>) -> Result<(), anyhow::Error> {
        let current_state = &self.state;
        // Now determine what will be the request type based on current state
        match current_state.state {
            State::SentUkeyClientInit => {
                debug!("Handling State::SentUkeyClientInit frame");
                let msg = Ukey2Message::decode(&*frame_data)?;
                self.update_state(
                    |e| {
                        e.server_init_data = Some(frame_data);
                    },
                    false,
                )
                .await;
                self.process_ukey2_server_init(&msg).await?;

                // Advance current state
                self.update_state(
                    |e: &mut InnerState| {
                        e.state = State::SentUkeyClientFinish;
                        e.encryption_done = true;
                    },
                    false,
                )
                .await;
            }
            State::SentUkeyClientFinish => {
                debug!("Handling State::SentUkeyClientFinish frame");
                let frame = location_nearby_connections::OfflineFrame::decode(&*frame_data)?;
                self.process_connection_response(&frame).await?;

                // Both connection responses are out; the next frame is the
                // receiver's paired key encryption.
                self.update_state(
                    |e: &mut InnerState| {
                        e.state = State::SentConnectionResponse;
                        e.server_init_data = Some(frame_data);
                        e.encryption_done = true;
                    },
                    false,
                )
                .await;
            }
            _ if self.unencrypted => {
                let offline = location_nearby_connections::OfflineFrame::decode(&*frame_data)?;
                self.process_offline_frame(offline).await?;
            }
            _ => {
                debug!("Handling SecureMessage frame");
                let smsg = match SecureMessage::decode(&*frame_data) {
                    Ok(m) => m,
                    Err(e) => {
                        // Not everything on an encrypted channel is encrypted.
                        // The peer signs off with a *plaintext* DISCONNECTION -
                        // measured as the 12 bytes
                        // 08 01 12 08 08 06 3a 04 08 00 10 00, which is
                        // OfflineFrame { V1, type: DISCONNECTION } - and trying
                        // to read that as a SecureMessage produced an alarming
                        // protobuf error for what is simply the other end
                        // hanging up.
                        if let Ok(plain) =
                            location_nearby_connections::OfflineFrame::decode(&*frame_data)
                        {
                            // Android may have queued this control before
                            // encryption was active. Never dispatch plaintext
                            // as session data or count it as a probe response.
                            if frame_data.len() <= 24 && plain.v1.as_ref().is_some_and(|v|
                                plain.version() == location_nearby_connections::offline_frame::Version::V1
                                && v.r#type() == location_nearby_connections::v1_frame::FrameType::KeepAlive
                                && v.keep_alive.is_some())
                            {
                                debug!("Ignoring a plaintext keepalive during an encrypted session");
                                return Ok(());
                            }
                            if plain.v1.as_ref().and_then(|v| v.r#type).map(|t| {
                                t == location_nearby_connections::v1_frame::FrameType::Disconnection
                                    as i32
                            }) == Some(true)
                            {
                                info!("Peer sent an unencrypted disconnect, ending session");
                                self.peer_disconnected().await;
                                return Err(anyhow!(crate::errors::AppError::NotAnError));
                            }
                        }
                        error!("Invalid secure frame ({e}), {} bytes", frame_data.len());
                        return Err(e.into());
                    }
                };
                self.decrypt_and_process_secure_message(&smsg).await?;
            }
        }

        Ok(())
    }

    fn medium_metadata(&self) -> location_nearby_connections::MediumMetadata {
        location_nearby_connections::MediumMetadata {
            supports_5_ghz: Some(true),
            // 6 GHz networks take WPA3 only, and the Linux join speaks WPA2. A
            // phone that opened one there would be out of reach.
            supports_6_ghz: Some(cfg!(not(target_os = "linux"))),
            // Which end of each direct link we can be: the one that joins the
            // network the peer opens.
            medium_role: self.upgrade_over.hotspot.then_some(
                location_nearby_connections::MediumRole {
                    support_wifi_direct_group_client: Some(true),
                    support_wifi_hotspot_client: Some(true),
                    ..Default::default()
                },
            ),
            ..Default::default()
        }
    }

    pub async fn send_connection_request(&mut self) -> Result<(), anyhow::Error> {
        let request = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::ConnectionRequest.into(),
                ),
                connection_request: Some(location_nearby_connections::ConnectionRequestFrame {
                    endpoint_id: Some(String::from_utf8_lossy(&self.endpoint_id).to_string()),
                    // What the peer shows as "sharing with you", so it follows
                    // the user's chosen name rather than the raw hostname.
                    endpoint_name: Some(crate::utils::device_name().into_bytes()),
                    endpoint_info: Some(
                        RemoteDeviceInfo {
                            name: crate::utils::device_name(),
                            device_type: DeviceType::Laptop,
                        }
                        .serialize(),
                    ),
                    // Declare what we can actually host.
                    //
                    // This claimed WIFI_LAN only, so a WIFI_HOTSPOT offer landed
                    // outside the negotiated set and the peer ignored it - which
                    // is the likeliest reason a hosted hotspot was never joined.
                    // Only claim it on the slow transport, where we really will
                    // bring one up; on TCP it would be a medium we never offer.
                    // Only claim WIFI_HOTSPOT when the send-side upgrade is
                    // enabled - otherwise we would invite the phone to negotiate
                    // a medium we then ignore, leaving it retrying.
                    mediums: [
                        (self.upgrade_over.hotspot, Medium::WifiHotspot),
                        (self.upgrade_over.lan, Medium::WifiLan),
                    ]
                    .into_iter()
                    .filter_map(|(on, medium)| on.then_some(medium.into()))
                    .collect(),
                    // Advertise 5GHz so the peer hosts its upgrade AP there.
                    //
                    // We sent no medium_metadata at all, so the phone assumed we
                    // were 2.4GHz-only and hosted its hotspot on 2.4GHz
                    // (frequency 2422 in the offer, and "2.4GHz Mediums:
                    // [WIFI_HOTSPOT]" in its own log). That is why the phone's
                    // hotspot crawled at 2-5 MB/s while WiFi-LAN over a 5GHz
                    // router 100ft away was far faster. Telling it we do 5GHz
                    // should let it pick the fast band.
                    medium_metadata: Some(self.medium_metadata()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };

        self.send_frame(request.encode_to_vec()).await?;

        Ok(())
    }

    pub async fn send_ukey2_client_init(&mut self) -> Result<(), anyhow::Error> {
        let (secret_key, public_key) = gen_ecdsa_keypair();

        let encoded_point = public_key.to_sec1_point(false);
        let x = encoded_point.x().unwrap();
        let y = encoded_point.y().unwrap();

        let pkey = GenericPublicKey {
            r#type: PublicKeyType::EcP256.into(),
            ec_p256_public_key: Some(EcP256PublicKey {
                x: encode_point(Bytes::from(x.to_vec()))?,
                y: encode_point(Bytes::from(y.to_vec()))?,
            }),
            ..Default::default()
        };

        let finish_frame = Ukey2Message {
            message_type: Some(ukey2_message::Type::ClientFinish.into()),
            message_data: Some(
                Ukey2ClientFinished {
                    public_key: Some(pkey.encode_to_vec()),
                }
                .encode_to_vec(),
            ),
        };

        let sha512 = Sha512::digest(finish_frame.encode_to_vec());
        let frame = Ukey2Message {
            message_type: Some(ukey2_message::Type::ClientInit.into()),
            message_data: Some(
                Ukey2ClientInit {
                    version: Some(1),
                    random: Some(gen_random(32)),
                    next_protocol: Some(String::from("AES_256_CBC-HMAC_SHA256")),
                    cipher_commitments: vec![CipherCommitment {
                        handshake_cipher: Some(Ukey2HandshakeCipher::P256Sha512.into()),
                        commitment: Some(sha512.to_vec()),
                    }],
                }
                .encode_to_vec(),
            ),
        };

        self.send_frame(frame.encode_to_vec()).await?;

        self.update_state(
            |e| {
                e.state = State::SentUkeyClientInit;
                e.private_key = Some(secret_key);
                e.client_init_msg_data = Some(frame.encode_to_vec());
                e.ukey_client_finish_msg_data = Some(finish_frame.encode_to_vec());
            },
            false,
        )
        .await;

        Ok(())
    }

    async fn process_ukey2_server_init(&mut self, msg: &Ukey2Message) -> Result<(), anyhow::Error> {
        if msg.message_type() != ukey2_message::Type::ServerInit {
            self.send_ukey2_alert(AlertType::BadMessageType).await?;
            return Err(anyhow!(
                "UKey2: message_type({:?}) != ServerInit",
                msg.message_type
            ));
        }

        let server_init = match Ukey2ServerInit::decode(msg.message_data()) {
            Ok(uk2si) => uk2si,
            Err(e) => {
                return Err(anyhow!("UKey2: Ukey2ClientFinished::decode: {}", e));
            }
        };

        if server_init.version() != 1 {
            self.send_ukey2_alert(AlertType::BadVersion).await?;
            return Err(anyhow!("UKey2: server_init.version != 1"));
        }

        if server_init.random().len() != 32 {
            self.send_ukey2_alert(AlertType::BadRandom).await?;
            return Err(anyhow!("UKey2: server_init.random.len != 32"));
        }

        if server_init.handshake_cipher() != Ukey2HandshakeCipher::P256Sha512 {
            self.send_ukey2_alert(AlertType::BadHandshakeCipher).await?;
            return Err(anyhow!("UKey2: handshake_cipher != P256Sha512"));
        }

        let server_public_key = match GenericPublicKey::decode(server_init.public_key()) {
            Ok(spk) => spk,
            Err(e) => {
                return Err(anyhow!("UKey2: GenericPublicKey::decode: {}", e));
            }
        };

        self.finalize_key_exchange(server_public_key).await?;
        self.send_frame(self.state.ukey_client_finish_msg_data.clone().unwrap())
            .await?;

        let frame = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::ConnectionResponse.into(),
                ),
                connection_response: Some(location_nearby_connections::ConnectionResponseFrame {
					response: Some(location_nearby_connections::connection_response_frame::ResponseStatus::Accept.into()),
					os_info: Some(location_nearby_connections::OsInfo {
						r#type: Some(location_nearby_connections::os_info::OsType::Linux.into())
					}),
					..Default::default()
				}),
                ..Default::default()
            }),
        };

        self.send_frame(frame.encode_to_vec()).await?;

        Ok(())
    }

    async fn process_connection_response(
        &mut self,
        frame: &location_nearby_connections::OfflineFrame,
    ) -> Result<(), anyhow::Error> {
        let v1_frame = frame
            .v1
            .as_ref()
            .ok_or_else(|| anyhow!("Missing required fields: offline.v1"))?;

        if v1_frame.r#type() != location_nearby_connections::v1_frame::FrameType::ConnectionResponse
        {
            return Err(anyhow!(format!(
                "Unexpected frame type: {:?}",
                v1_frame.r#type()
            )));
        }

        if v1_frame.connection_response.is_none() {
            return Err(anyhow!("Unexpected None connection_response"));
        }

        if v1_frame.connection_response.as_ref().unwrap().response() != ResponseStatus::Accept {
            return Err(anyhow!("Connection rejected by third party"));
        }

        // Nothing encrypted goes out yet: see
        // `process_paired_key_encryption_frame`.
        Ok(())
    }

    async fn decrypt_and_process_secure_message(
        &mut self,
        smsg: &SecureMessage,
    ) -> Result<(), anyhow::Error> {
        let key = self
            .state
            .recv_hmac_key
            .as_ref()
            .ok_or_else(|| anyhow!("secure message before the key exchange"))?;
        let mut hmac = HmacSha256::new_from_slice(key)?;
        hmac.update(&smsg.header_and_body);
        // Constant-time, so the comparison doesn't leak how much matched.
        hmac.verify_slice(&smsg.signature)
            .map_err(|_| anyhow!("hmac!=signature"))?;

        let header_and_body = HeaderAndBody::decode(&*smsg.header_and_body)?;

        let mut msg_data = header_and_body.body;
        let key = self.state.decrypt_key.as_ref().unwrap();

        let decrypted =
            crate::hdl::aes256_cbc_decrypt(key, header_and_body.header.iv(), &mut msg_data)?;

        let d2d_msg = DeviceToDeviceMessage::decode(decrypted)?;

        let seq = self.get_client_seq_inc().await;
        if d2d_msg.sequence_number() != seq {
            return Err(anyhow!(
                "Error d2d_msg.sequence_number invalid ({} vs {})",
                d2d_msg.sequence_number(),
                seq
            ));
        }

        let offline = location_nearby_connections::OfflineFrame::decode(d2d_msg.message())?;
        self.process_offline_frame(offline).await
    }

    /// Handle one frame from the peer once it is plaintext: decrypted, or read
    /// as-is from an upgraded channel the peer runs without encryption.
    async fn process_offline_frame(
        &mut self,
        offline: location_nearby_connections::OfflineFrame,
    ) -> Result<(), anyhow::Error> {
        let v1_frame = offline
            .v1
            .as_ref()
            .ok_or_else(|| anyhow!("Missing required fields: offline.v1"))?;
        match v1_frame.r#type() {
            location_nearby_connections::v1_frame::FrameType::PayloadTransfer => {
                trace!("Received FrameType::PayloadTransfer");
                let payload_transfer = v1_frame
                    .payload_transfer
                    .as_ref()
                    .ok_or_else(|| anyhow!("Missing required fields: payload_transfer"))?;

                if payload_transfer.packet_type() == PacketType::Control {
                    let event = payload_transfer.control_message.as_ref().map(|m| m.event());
                    let offset = payload_transfer
                        .control_message
                        .as_ref()
                        .and_then(|m| m.offset);
                    debug!("Received PayloadTransfer CONTROL: event={event:?} offset={offset:?}");
                    if let Some(
                        location_nearby_connections::payload_transfer_frame::control_message::EventType::PayloadCanceled,
                    ) = event
                    {
                        self.update_state(
                            |e| {
                                e.state = State::Cancelled;
                            },
                            true,
                        )
                        .await;
                        return Err(anyhow!(crate::errors::AppError::NotAnError));
                    }
                    if let Some(
                        location_nearby_connections::payload_transfer_frame::control_message::EventType::PayloadError,
                    ) = event
                    {
                        self.update_state(
                            |e| {
                                e.state = State::Disconnected;
                            },
                            true,
                        )
                        .await;
                        return Err(anyhow!("Peer reported PAYLOAD_ERROR"));
                    }
                    // PAYLOAD_RECEIVED_ACK or unknown control event: do not abort the transfer.
                    return Ok(());
                }

                let header = payload_transfer
                    .payload_header
                    .as_ref()
                    .ok_or_else(|| anyhow!("Missing required fields: payload_header"))?;
                let chunk = payload_transfer
                    .payload_chunk
                    .as_ref()
                    .ok_or_else(|| anyhow!("Missing required fields: payload_chunk"))?;

                match header.r#type() {
                    payload_header::PayloadType::Bytes => {
                        // Once per chunk, so `trace`.
                        trace!("Processing PayloadType::Bytes");
                        let payload_id = header.id();

                        if let Some(buffer) = crate::hdl::buffer_bytes_chunk(
                            &mut self.state.payload_buffers,
                            payload_id,
                            header.total_size(),
                            chunk,
                            SANE_FRAME_LENGTH as usize,
                        )? {
                            let innner_frame = sharing_nearby::Frame::decode(buffer.as_slice())?;
                            self.process_transfer_setup(&innner_frame).await?;
                        }
                    }
                    payload_header::PayloadType::File => {
                        error!("Unhandled PayloadType::File: {:?}", header.r#type())
                    }
                    payload_header::PayloadType::Stream => {
                        error!("Unhandled PayloadType::Stream: {:?}", header.r#type())
                    }
                    payload_header::PayloadType::UnknownPayloadType => {
                        error!(
                            "Invalid PayloadType::UnknownPayloadType: {:?}",
                            header.r#type()
                        )
                    }
                }
            }
            location_nearby_connections::v1_frame::FrameType::KeepAlive => {
                if let Some(ka) = &v1_frame.keep_alive {
                    if !ka.ack() {
                        self.encrypt_and_send(&super::keep_alive(true, ka.seq_num))
                            .await?;
                    } else if !self.unencrypted && self.probe.is_some() && self.probe == ka.seq_num
                    {
                        self.probe = None;
                    }
                }
            }
            location_nearby_connections::v1_frame::FrameType::BandwidthUpgradeRetry => {
                info!(
                    "Received BandwidthUpgradeRetry: {:?}",
                    v1_frame.bandwidth_upgrade_retry
                );
                // Answer with what we support.
                //
                // The peer announces its mediums and waits for ours before
                // choosing one - the receive path has done this for a while, the
                // send path never did. With no answer the phone's negotiated set
                // collapsed to WIFI_LAN alone
                // ("2.4GHz Mediums: [WIFI_LAN]"), which it then could not host
                // with WiFi off: "failed to start listening for incoming Wifi
                // connections", retrying every 32s forever. WIFI_HOTSPOT never
                // entered consideration, so our offer was never weighed.
                if let Err(e) = self.send_supported_mediums().await {
                    warn!("send_supported_mediums failed: {e}");
                }
            }
            location_nearby_connections::v1_frame::FrameType::BandwidthUpgradeNegotiation => {
                info!(
                    "Bandwidth upgrade: peer sent {}",
                    v1_frame
                        .bandwidth_upgrade_negotiation
                        .as_ref()
                        .map(describe_bwu_frame)
                        .unwrap_or_else(|| "none".to_owned())
                );

                #[cfg(all(
                    feature = "experimental",
                    any(target_os = "windows", target_os = "linux")
                ))]
                if let Some(bun) = &v1_frame.bandwidth_upgrade_negotiation {
                    use location_nearby_connections::bandwidth_upgrade_negotiation_frame::EventType;
                    if self.upgrade_tx.is_none() || self.upgraded || !send_wifi_upgrade_enabled() {
                        return Ok(());
                    }
                    match bun.event_type() {
                        EventType::UpgradePathAvailable if !self.join_started => {
                            if let Some(info) = bun.upgrade_path_info.as_ref() {
                                self.start_upgrade(info);
                            }
                        }
                        EventType::LastWriteToPriorChannel | EventType::SafeToClosePriorChannel
                            if self.join_started =>
                        {
                            // Wait for the other socket before releasing the old
                            // one, even if LAST_WRITE raced the introduction ACK.
                            self.wait_for_socket().await?;
                            if bun.event_type() == EventType::LastWriteToPriorChannel {
                                self.send_safe_to_close_prior_channel().await?;
                            }
                            self.switch_to_upgraded_medium().await?;
                        }
                        EventType::UpgradeFailure => self.join_failed.cancel(),
                        _ => {}
                    }
                }
            }
            location_nearby_connections::v1_frame::FrameType::Disconnection => {
                // The remote device closed the session (normal after a transfer
                // completes). End cleanly rather than logging it as an error.
                info!("Received disconnect frame, ending session");
                self.peer_disconnected().await;
                return Err(anyhow!(crate::errors::AppError::NotAnError));
            }
            _ => {
                error!(
                    "Unhandled offline frame encrypted: type={:?}",
                    offline.v1.as_ref().and_then(|v| v.r#type)
                );
            }
        }

        Ok(())
    }

    /// The peer hung up.
    ///
    /// Once everything is sent, that is the receiver confirming it has the
    /// data, and only then is the transfer Finished. Anywhere earlier it is a
    /// failure the UI has to be told about, or it keeps showing the last step
    /// as if still working.
    async fn peer_disconnected(&mut self) {
        if matches!(
            self.state.state,
            State::Finished | State::Cancelled | State::Rejected | State::Disconnected
        ) {
            return;
        }
        let state = if self.hang_up_deadline.is_some() {
            State::Finished
        } else {
            State::Disconnected
        };
        #[cfg(all(feature = "experimental", target_os = "linux"))]
        if let (State::Finished, Some(since), Some(meta)) =
            (&state, self.shared_since, &self.state.transfer_metadata)
        {
            if let Some(phone) = &meta.source {
                crate::hdl::note_shared_speed(&phone.name, meta.total_bytes, since.elapsed());
            }
        }
        self.update_state(
            |e| {
                e.state = state;
            },
            true,
        )
        .await;
    }

    async fn process_transfer_setup(
        &mut self,
        frame: &sharing_nearby::Frame,
    ) -> Result<(), anyhow::Error> {
        let v1_frame = frame
            .v1
            .as_ref()
            .ok_or_else(|| anyhow!("Missing required fields: sharing.v1"))?;

        if v1_frame.r#type() == sharing_nearby::v1_frame::FrameType::Cancel {
            info!("Transfer canceled");
            self.update_state(
                |e| {
                    e.state = State::Cancelled;
                },
                true,
            )
            .await;
            self.disconnection().await?;
            return Err(anyhow!(crate::errors::AppError::NotAnError));
        }

        match self.state.state {
            State::SentConnectionResponse => {
                debug!("Processing State::SentConnectionResponse");
                self.process_paired_key_encryption_frame(v1_frame).await?;
                self.update_state(
                    |e| {
                        e.state = State::SentPairedKeyResult;
                    },
                    false,
                )
                .await;
            }
            State::SentPairedKeyResult => {
                debug!("Processing State::SentPairedKeyResult");
                self.process_paired_key_result(v1_frame).await?;
                self.update_state(
                    |e| {
                        e.state = State::SentIntroduction;
                    },
                    true,
                )
                .await;
            }
            State::SentIntroduction => {
                debug!("Processing State::SentIntroduction");
                self.process_consent(v1_frame).await?;
            }
            State::SendingFiles => {}
            _ => {
                info!(
                    "Unhandled connection state in process_transfer_setup: {:?}",
                    self.state.state
                );
            }
        }

        Ok(())
    }

    async fn process_paired_key_encryption_frame(
        &mut self,
        v1_frame: &sharing_nearby::V1Frame,
    ) -> Result<(), anyhow::Error> {
        if v1_frame.paired_key_encryption.is_none() {
            return Err(anyhow!("Missing required fields"));
        }

        // Ours goes out only now, in reply to the receiver's, because the
        // receiver's is the first sign that its side of the channel is
        // encrypted. A receiver switches to encryption only after sending its
        // connection response, and sending ours the moment that response
        // arrived could beat the switch over BLE: a Pixel then read our first
        // encrypted frame as plaintext, dropped it ("invalid OfflineFrame"),
        // rejected the next one with "Incorrect sequence number" and hung up
        // before the user saw anything. Receivers, ours included, send theirs
        // without waiting for the sender's.
        let paired_encryption = sharing_nearby::Frame {
            version: Some(sharing_nearby::frame::Version::V1.into()),
            v1: Some(sharing_nearby::V1Frame {
                r#type: Some(sharing_nearby::v1_frame::FrameType::PairedKeyEncryption.into()),
                paired_key_encryption: Some(sharing_nearby::PairedKeyEncryptionFrame {
                    secret_id_hash: Some(gen_random(6)),
                    signed_data: Some(gen_random(72)),
                    qr_code_handshake_data: self
                        .qr_key
                        .as_ref()
                        .zip(self.auth_key.as_deref())
                        .map(|(key, auth_key)| crate::qr::handshake_signature(key, auth_key)),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };
        self.send_encrypted_frame(&paired_encryption).await?;

        let paired_result = sharing_nearby::Frame {
            version: Some(sharing_nearby::frame::Version::V1.into()),
            v1: Some(sharing_nearby::V1Frame {
                r#type: Some(sharing_nearby::v1_frame::FrameType::PairedKeyResult.into()),
                paired_key_result: Some(sharing_nearby::PairedKeyResultFrame {
                    status: Some(paired_key_result_frame::Status::Unable.into()),
                }),
                ..Default::default()
            }),
        };

        self.send_encrypted_frame(&paired_result).await?;

        Ok(())
    }

    async fn process_paired_key_result(
        &mut self,
        v1_frame: &sharing_nearby::V1Frame,
    ) -> Result<(), anyhow::Error> {
        if v1_frame.paired_key_result.is_none() {
            return Err(anyhow!("Missing required fields"));
        }

        let mut file_metadata: Vec<FileMetadata> = vec![];
        let mut text_metadata: Vec<TextMetadata> = vec![];
        let mut transferred_files: HashMap<i64, InternalFileInfo> = HashMap::new();
        let mut total_to_send = 0;
        let mut pending_text: Option<(i64, Vec<u8>)> = None;
        match &self.payload {
            OutboundPayload::Files(files) => {
                for f in files {
                    // A file that can't be sent fails the transfer. Skipping it
                    // used to send the rest and report Finished, so the user
                    // was told everything went when some of it never left.
                    let path = Path::new(f);
                    if !path.is_file() {
                        return Err(anyhow!("can't send {f}: it is not a file"));
                    }

                    let file = File::open(f).map_err(|e| anyhow!("can't open {f}: {e}"))?;
                    let fmetadata = file
                        .metadata()
                        .map_err(|e| anyhow!("can't read the size of {f}: {e}"))?;

                    let ftype = mime_guess::from_path(path)
                        .first_or_octet_stream()
                        .to_string();

                    let meta_type = if ftype.starts_with("image/") {
                        file_metadata::Type::Image
                    } else if ftype.starts_with("video/") {
                        file_metadata::Type::Video
                    } else if ftype.starts_with("audio/") {
                        file_metadata::Type::Audio
                    } else if path.extension().unwrap_or_default() == "apk" {
                        file_metadata::Type::App
                    } else {
                        file_metadata::Type::Unknown
                    };

                    info!("File type to send: {}", ftype);
                    let fname = path
                        .file_name()
                        .ok_or_else(|| anyhow!("Failed to get file_name for {f}"))?;
                    let fmeta = FileMetadata {
                        // The attachment id, distinct from the payload id and
                        // required. Google's receiver swaps an id of 0 for a
                        // random one but files the payload under 0, so it never
                        // pairs the payload with its attachment: Windows Quick
                        // Share saved the file and still said "Can't complete
                        // transfer".
                        id: Some(rand::rng().random::<i64>()),
                        payload_id: Some(rand::rng().random::<i64>()),
                        name: Some(fname.to_string_lossy().into_owned()),
                        size: Some(fmetadata.len() as i64),
                        mime_type: Some(ftype),
                        r#type: Some(meta_type.into()),
                    };
                    transferred_files.insert(
                        fmeta.payload_id(),
                        InternalFileInfo {
                            file_url: path.to_path_buf(),
                            bytes_transferred: 0,
                            total_size: fmeta.size(),
                            file: Some(file),
                            ..Default::default()
                        },
                    );
                    file_metadata.push(fmeta);
                    total_to_send += fmetadata.len();
                }
            }
            OutboundPayload::Text(text) => {
                let payload_id = rand::rng().random::<i64>();
                let bytes = text.clone().into_bytes();
                total_to_send += bytes.len() as u64;

                // Detect URLs so Android opens them in a browser; otherwise
                // send as plain text.
                let trimmed = text.trim();
                let ttype = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
                    text_metadata::Type::Url
                } else {
                    text_metadata::Type::Text
                };

                text_metadata.push(TextMetadata {
                    text_title: Some(text.chars().take(64).collect::<String>()),
                    r#type: Some(ttype.into()),
                    payload_id: Some(payload_id),
                    size: Some(bytes.len() as i64),
                    id: Some(rand::rng().random::<i64>()),
                });

                pending_text = Some((payload_id, bytes));
            }
        }
        self.state.outbound_text = pending_text;

        self.update_state(
            |e| {
                if let Some(tmd) = e.transfer_metadata.as_mut() {
                    tmd.total_bytes = total_to_send;
                }
                e.transferred_files = transferred_files;
            },
            false,
        )
        .await;

        let introduction = sharing_nearby::Frame {
            version: Some(sharing_nearby::frame::Version::V1.into()),
            v1: Some(sharing_nearby::V1Frame {
                r#type: Some(sharing_nearby::v1_frame::FrameType::Introduction.into()),
                introduction: Some(IntroductionFrame {
                    file_metadata,
                    text_metadata,
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };

        self.send_encrypted_frame(&introduction).await?;

        // Ask for the faster medium while the user on the other side is still
        // deciding. The phone brings its hotspot up, and we find it, in time
        // that would otherwise be spent sending over Bluetooth.
        #[cfg(all(feature = "experimental", target_os = "linux"))]
        if self.upgrade_tx.is_some()
            && send_wifi_upgrade_enabled()
            && self.state.outbound_text.is_none()
        {
            self.send_supported_mediums().await?;
            self.send_upgrade_path_request().await?;
        }

        Ok(())
    }

    async fn process_consent(
        &mut self,
        v1_frame: &sharing_nearby::V1Frame,
    ) -> Result<(), anyhow::Error> {
        if v1_frame.r#type() != sharing_nearby::v1_frame::FrameType::Response
            || v1_frame.connection_response.is_none()
        {
            return Err(anyhow!("Missing required fields"));
        }

        match v1_frame.connection_response.as_ref().unwrap().status() {
            sharing_nearby::connection_response_frame::Status::Accept => {
                #[cfg(test)]
                if self.benchmark_plain_payload {
                    self.unencrypted = true;
                }
                info!("State is now State::SendingFiles");
                // Only an explicit LAN TCP send measures shared-network speed.
                #[cfg(all(feature = "experimental", target_os = "linux"))]
                if self.measure_shared_speed && self.switch_tx.is_none() {
                    self.shared_since = Some(std::time::Instant::now());
                }
                #[cfg(all(
                    feature = "experimental",
                    any(target_os = "windows", target_os = "linux")
                ))]
                self.accepted.cancel();
                self.update_state(
                    |e| {
                        e.state = State::SendingFiles;
                    },
                    true,
                )
                .await;

                // If we're sending a text payload, emit it as a single Bytes
                // payload and finish (there are no files to loop over).
                if let Some((payload_id, bytes)) = self.state.outbound_text.take() {
                    self.send_text_payload(payload_id, bytes).await?;
                    // Finished only once the receiver confirms; see
                    // `peer_disconnected`.
                    self.update_state(
                        |e| {
                            if let Some(tmd) = e.transfer_metadata.as_mut() {
                                tmd.ack_bytes = tmd.total_bytes;
                            }
                        },
                        true,
                    )
                    .await;
                    self.await_peer_hang_up();
                    return Ok(());
                }

                // Kick off a bandwidth upgrade, but do NOT wait for it.
                //
                // Event-driven, not timer-driven. The old design blocked here
                // for a fixed 30s hoping the upgrade would land, then fell back
                // to BLE - but the slow part (Windows associating to the phone's
                // WiFi-Direct group owner) takes a *variable* 5-30s, so a fixed
                // deadline was always wrong: too short and a slow-but-fine join
                // is abandoned, too long and every genuine BLE-only transfer
                // stalls up front. Instead: announce our mediums and ask for a
                // path once, then start streaming file data over BLE right away.
                // When the switch event fires (see the SafeToClose handler) the
                // socket is spliced under the duplex and the very next chunk
                // goes over WiFi - whenever that happens, however long it took.
                // The send-side WiFi upgrade (join the phone's hotspot) rides
                // along with it, on by default - see send_wifi_upgrade_enabled.
                // On Linux this went out with the introduction.
                #[cfg(all(feature = "experimental", target_os = "windows"))]
                if self.upgrade_tx.is_some() && send_wifi_upgrade_enabled() {
                    info!("Requesting a bandwidth upgrade; streaming over BLE meanwhile");
                    let _ = self.send_supported_mediums().await;
                    let _ = self.send_upgrade_path_request().await;
                }

                // With a LAN route, Bluetooth only bootstraps the hotspot.
                // Hold all files locally until the upgrade succeeds so falling
                // back cannot resend a completed file or its empty end marker.
                #[cfg(all(
                    feature = "experimental",
                    any(target_os = "windows", target_os = "linux")
                ))]
                if self.upgrade_over.hotspot && !self.upgrade_over.lan && !self.upgraded {
                    self.wait_for_direct_link().await?;
                }

                let ids: Vec<i64> = self.state.transferred_files.keys().cloned().collect();
                info!("We are sending: {:?}", ids);
                let mut ids_iter = ids.into_iter();
                // Throughput, reported every 5s. The only way to tell "the
                // switch happened but the data path is slow" from "the link
                // itself is slow" without external tools - the previous crawl
                // over WiFi (ping to the AP was clean) needed exactly this.
                let mut tp_bytes: u64 = 0;
                let mut tp_last = std::time::Instant::now();
                #[cfg(all(
                    feature = "experimental",
                    any(target_os = "windows", target_os = "linux")
                ))]
                let offer_due = tokio::time::Instant::now() + HOTSPOT_OFFER_BOUND;
                // Loop through all files
                loop {
                    let current = match ids_iter.next() {
                        Some(i) => i,
                        None => {
                            // Sent is not received: Finished waits for the
                            // receiver to confirm; see `peer_disconnected`.
                            info!("All files sent; waiting for the receiver to confirm");
                            // Breaking instead of NotAnError so `handle` keeps
                            // reading until the peer hangs up.
                            self.await_peer_hang_up();
                            break;
                        }
                    };

                    // Ask for a faster medium before committing to a long send.
                    // Only worth it where the transport is slow enough to care -
                    // `chunk_size` was lowered precisely because this one is.
                    // `!self.upgraded` is essential, not just an optimisation.
                    // Once switched, this socket carries encrypted payload; a
                    // negotiation frame injected into that stream is garbage to
                    // the peer, which stops reading - the socket fills, our write
                    // blocks forever, and the transfer dies with a broken pipe
                    // having sent zero bytes. This ran on every file because
                    // chunk_size stays small after the upgrade.
                    // Re-nudge the upgrade per file, opt-in. The initial request
                    // is sent once before the loop; this just keeps prompting a
                    // peer that hasn't offered yet, and only when the send-side
                    // WiFi upgrade is enabled. Stop once an upgrade is running
                    // (`!self.join_started`): the phone has already offered a
                    // path and is hosting it, so another UPGRADE_PATH_REQUEST is
                    // the redundant frame it rejects as "Upgrade in progress".
                    // Never after we've switched (`!self.upgraded`) - a
                    // negotiation frame in the encrypted payload stream wedges the
                    // peer.
                    #[cfg(all(
                        feature = "experimental",
                        any(target_os = "windows", target_os = "linux")
                    ))]
                    if self.upgrade_tx.is_some()
                        && self.chunk_size < 512 * 1024
                        && !self.upgraded
                        && !self.join_started
                        && send_wifi_upgrade_enabled()
                    {
                        if let Err(e) = self.send_upgrade_path_request().await {
                            warn!("send_upgrade_path_request failed: {e}");
                        }
                    }

                    // Loop until we reached end of file
                    loop {
                        // Answer anything the peer has sent - KeepAlive above
                        // all - before spending another chunk's worth of time
                        // writing. Without this the peer hears nothing for the
                        // whole transfer and closes at its 30s timeout.
                        self.service_pending_frames().await?;

                        // Stop feeding payload the moment the join is ready, and
                        // do not resume until the stream has actually moved.
                        //
                        // The peer promotes its own channel when it receives
                        // CLIENT_INTRODUCTION, not when the old channel closes.
                        // Its log is explicit about both the moment and the
                        // cost: "replaced endpoint's channel from ENCRYPTED_BLE
                        // to ENCRYPTED_WIFI_HOTSPOT" at 13:24:38.394, while this
                        // side went on writing payload over BLE until 13:24:47
                        // because the transport was still draining a 32 KB chunk
                        // queued before any of this began. Nine seconds of
                        // writing to a channel the peer had already replaced,
                        // and the transfer never lined up again - it stopped at
                        // the 98304 bytes BLE had delivered and the peer
                        // cancelled sixty seconds later.
                        //
                        // Holding here empties the transport's backlog instead
                        // of growing it, so the splice happens promptly once the
                        // peer releases the old channel. Waiting is done by
                        // servicing frames, which is also how the event we are
                        // waiting for - the peer's LAST_WRITE - arrives.
                        //
                        // A vanished peer must not hold the adapter forever.
                        #[cfg(all(
                            feature = "experimental",
                            any(target_os = "windows", target_os = "linux")
                        ))]
                        while self.join_ready.is_cancelled()
                            && !self.upgraded
                            && self.switch_tx.is_some()
                        {
                            tokio::time::timeout(Duration::from_secs(15), self.await_next_frame())
                                .await??;
                        }

                        #[cfg(all(
                            feature = "experimental",
                            any(target_os = "windows", target_os = "linux")
                        ))]
                        if self.upgrade_over.hotspot
                            && !self.upgraded
                            && (self.join_failed.is_cancelled()
                                || !self.join_started && tokio::time::Instant::now() > offer_due)
                        {
                            if !self.upgrade_over.lan {
                                // The peer is reachable without Bluetooth, and
                                // it does not move back onto the shared network
                                // within a session that was to have a hotspot.
                                self.disconnection().await?;
                                return Err(anyhow!(crate::errors::AppError::NoDirectLink));
                            }
                            self.ask_for_the_shared_network().await?;
                        }

                        let tp_elapsed = tp_last.elapsed();
                        if tp_elapsed >= std::time::Duration::from_secs(5) {
                            info!(
                                "Send throughput: {:.0} KiB/s",
                                tp_bytes as f64 / 1024.0 / tp_elapsed.as_secs_f64()
                            );
                            tp_bytes = 0;
                            tp_last = std::time::Instant::now();
                        }

                        let curr_state = self
                            .state
                            .transferred_files
                            .get(&current)
                            .ok_or_else(|| anyhow!("missing file for payload"))?;
                        let offset = curr_state.bytes_transferred;
                        let total = curr_state.total_size;
                        // Limit reads to what we announced. A zero-length file
                        // still needs its final, empty chunk.
                        let want = (total - offset).min(self.chunk_size as i64) as usize;
                        let mut buffer = vec![0; want];
                        let bytes_read = curr_state
                            .file
                            .as_ref()
                            .ok_or_else(|| anyhow!("file not open"))?
                            .read(&mut buffer)?;
                        if bytes_read == 0 && want != 0 {
                            return Err(anyhow!(
                                "file shrank while sending: {offset} of {total} bytes read"
                            ));
                        }
                        buffer.truncate(bytes_read);
                        tp_bytes += bytes_read as u64;
                        let payload_header = PayloadHeader {
                            id: Some(current),
                            r#type: Some(payload_header::PayloadType::File.into()),
                            total_size: Some(total),
                            is_sensitive: Some(false),
                            file_name: curr_state
                                .file_url
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned()),
                            ..Default::default()
                        };
                        let mut frame = OfflineFrame {
                            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
                            v1: Some(location_nearby_connections::V1Frame {
                                r#type: Some(location_nearby_connections::v1_frame::FrameType::PayloadTransfer.into()),
                                payload_transfer: Some(PayloadTransferFrame {
                                    packet_type: Some(PacketType::Data.into()),
                                    payload_header: Some(payload_header),
                                    payload_chunk: Some(PayloadChunk {
                                        offset: Some(offset),
                                        flags: Some(0),
                                        body: Some(buffer),
                                    }),
                                    ..Default::default()
                                }),
                                ..Default::default()
                            }),
                        };
                        if bytes_read != 0 {
                            self.encrypt_and_send(&frame).await?;
                            if let Some(file) = self.state.transferred_files.get_mut(&current) {
                                file.bytes_transferred += bytes_read as i64;
                            }
                            if let Some(meta) = self.state.transfer_metadata.as_mut() {
                                meta.ack_bytes += bytes_read as u64;
                            }
                            self.publish_progress();
                        }
                        if offset + bytes_read as i64 == total {
                            let transfer = frame
                                .v1
                                .as_mut()
                                .unwrap()
                                .payload_transfer
                                .as_mut()
                                .unwrap();
                            transfer.payload_chunk = Some(PayloadChunk {
                                offset: Some(total),
                                flags: Some(1),
                                body: Some(vec![]),
                            });
                            self.encrypt_and_send(&frame).await?;
                            self.state.transferred_files.remove(&current);
                            break;
                        }
                    }
                }
            }
            sharing_nearby::connection_response_frame::Status::Reject
            | sharing_nearby::connection_response_frame::Status::NotEnoughSpace
            | sharing_nearby::connection_response_frame::Status::UnsupportedAttachmentType
            | sharing_nearby::connection_response_frame::Status::TimedOut => {
                let status = v1_frame.connection_response.as_ref().unwrap().status();
                warn!("Cannot process: consent denied: {status:?}");
                // A decline is the receiver's answer, not a failure, and the UI
                // says "Transfer rejected" for it. It used to be reported as
                // Disconnected, which shows "Unexpected disconnection". The
                // other statuses are the transfer failing on the receiver's
                // side - no space, a type it can't take, nobody answering.
                let state = if status == sharing_nearby::connection_response_frame::Status::Reject {
                    State::Rejected
                } else {
                    State::Disconnected
                };
                self.update_state(
                    |e| {
                        e.state = state;
                    },
                    true,
                )
                .await;
                self.disconnection().await?;
                return Err(anyhow!(crate::errors::AppError::NotAnError));
            }
            sharing_nearby::connection_response_frame::Status::Unknown => {
                error!("Unknown consent type: aborting");
                self.update_state(
                    |e| {
                        e.state = State::Disconnected;
                    },
                    true,
                )
                .await;
                self.disconnection().await?;
                return Err(anyhow!(crate::errors::AppError::NotAnError));
            }
        }

        Ok(())
    }

    async fn send_text_payload(
        &mut self,
        payload_id: i64,
        bytes: Vec<u8>,
    ) -> Result<(), anyhow::Error> {
        let total_size = bytes.len() as i64;
        let payload_header = PayloadHeader {
            id: Some(payload_id),
            r#type: Some(payload_header::PayloadType::Bytes.into()),
            total_size: Some(total_size),
            is_sensitive: Some(false),
            ..Default::default()
        };

        // The text content itself as the payload body.
        let wrapper = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::PayloadTransfer.into(),
                ),
                payload_transfer: Some(PayloadTransferFrame {
                    packet_type: Some(PacketType::Data.into()),
                    payload_chunk: Some(PayloadChunk {
                        offset: Some(0),
                        flags: Some(0),
                        body: Some(bytes),
                    }),
                    payload_header: Some(payload_header.clone()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };
        self.encrypt_and_send(&wrapper).await?;

        // Final empty chunk flagged as the last one.
        let wrapper = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::PayloadTransfer.into(),
                ),
                payload_transfer: Some(PayloadTransferFrame {
                    packet_type: Some(PacketType::Data.into()),
                    payload_chunk: Some(PayloadChunk {
                        offset: Some(total_size),
                        flags: Some(1),
                        body: Some(vec![]),
                    }),
                    payload_header: Some(payload_header),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };
        self.encrypt_and_send(&wrapper).await?;

        Ok(())
    }

    /// Leave the session open for the receiver to close; see
    /// `PEER_HANG_UP_GRACE`.
    fn await_peer_hang_up(&mut self) {
        self.hang_up_deadline = Some(tokio::time::Instant::now() + PEER_HANG_UP_GRACE);
    }

    async fn disconnection(&mut self) -> Result<(), anyhow::Error> {
        let frame = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::Disconnection.into(),
                ),
                disconnection: Some(location_nearby_connections::DisconnectionFrame {
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };

        if self.state.encryption_done {
            self.encrypt_and_send(&frame).await
        } else {
            self.send_frame(frame.encode_to_vec()).await
        }
    }

    async fn finalize_key_exchange(
        &mut self,
        raw_peer_key: GenericPublicKey,
    ) -> Result<(), anyhow::Error> {
        let peer_p256_key = raw_peer_key
            .ec_p256_public_key
            .ok_or_else(|| anyhow!("Missing required fields"))?;

        let mut bytes = vec![0x04];
        bytes.extend_from_slice(&decode_point(&peer_p256_key.x)?);
        bytes.extend_from_slice(&decode_point(&peer_p256_key.y)?);

        let encoded_point = Sec1Point::from_bytes(bytes)?;
        // `from_bytes` only validates the *encoding*; the point may still not lie
        // on the curve, in which case `from_sec1_point` yields none and
        // CtOption::unwrap() would panic on peer-supplied bytes.
        let peer_key: PublicKey = Option::from(PublicKey::from_sec1_point(&encoded_point))
            .ok_or_else(|| anyhow!("Invalid peer public key: point is not on the P-256 curve"))?;
        let priv_key = self.state.private_key.as_ref().unwrap();

        let dhs = diffie_hellman(priv_key.to_nonzero_scalar(), peer_key.as_affine());
        let derived_secret = Sha256::digest(dhs.raw_secret_bytes());

        let mut ukey_info: Vec<u8> = vec![];
        ukey_info.extend_from_slice(self.state.client_init_msg_data.as_ref().unwrap());
        ukey_info.extend_from_slice(self.state.server_init_data.as_ref().unwrap());

        let D2DKeys {
            auth_string,
            client_key,
            client_hmac_key,
            server_key,
            server_hmac_key,
        } = derive_d2d_keys(&derived_secret, &ukey_info)?;
        self.auth_key = Some(auth_string.clone());

        self.update_state(
            |e| {
                e.decrypt_key = Some(server_key);
                e.recv_hmac_key = Some(server_hmac_key);
                e.encrypt_key = Some(client_key);
                e.send_hmac_key = Some(client_hmac_key);
                e.pin_code = Some(to_four_digit_string(&auth_string));
                e.encryption_done = true;

                if let Some(ref mut tm) = e.transfer_metadata {
                    tm.pin_code = Some(to_four_digit_string(&auth_string));
                }
            },
            true,
        )
        .await;

        info!("Pin code ready: {}", self.state.pin_code.is_some());

        Ok(())
    }

    async fn send_ukey2_alert(&mut self, atype: AlertType) -> Result<(), anyhow::Error> {
        let alert = Ukey2Alert {
            r#type: Some(atype.into()),
            error_message: None,
        };

        let data = Ukey2Message {
            message_type: Some(atype.into()),
            message_data: Some(alert.encode_to_vec()),
        };

        self.send_frame(data.encode_to_vec()).await
    }

    async fn send_encrypted_frame(
        &mut self,
        frame: &sharing_nearby::Frame,
    ) -> Result<(), anyhow::Error> {
        let frame_data = frame.encode_to_vec();
        let body_size = frame_data.len();

        let payload_header = PayloadHeader {
            id: Some(rand::rng().random_range(i64::MIN..i64::MAX)),
            r#type: Some(payload_header::PayloadType::Bytes.into()),
            total_size: Some(body_size as i64),
            is_sensitive: Some(false),
            ..Default::default()
        };

        let transfer = PayloadTransferFrame {
            packet_type: Some(PacketType::Data.into()),
            payload_chunk: Some(PayloadChunk {
                offset: Some(0),
                flags: Some(0),
                body: Some(frame_data),
            }),
            payload_header: Some(payload_header.clone()),
            ..Default::default()
        };

        let wrapper = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::PayloadTransfer.into(),
                ),
                payload_transfer: Some(transfer),
                ..Default::default()
            }),
        };

        // Encrypt and send offline
        self.encrypt_and_send(&wrapper).await?;

        // Send lastChunk
        let transfer = PayloadTransferFrame {
            packet_type: Some(PacketType::Data.into()),
            payload_chunk: Some(PayloadChunk {
                offset: Some(body_size as i64),
                flags: Some(1), // lastChunk
                body: Some(vec![]),
            }),
            payload_header: Some(payload_header),
            ..Default::default()
        };

        let wrapper = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::PayloadTransfer.into(),
                ),
                payload_transfer: Some(transfer),
                ..Default::default()
            }),
        };

        // Encrypt and send offline
        self.encrypt_and_send(&wrapper).await?;

        Ok(())
    }

    async fn encrypt_and_send(&mut self, frame: &OfflineFrame) -> Result<(), anyhow::Error> {
        if self.unencrypted {
            return self.send_frame(frame.encode_to_vec()).await;
        }
        self.get_server_seq_inc().await;
        let wire = super::crypto::secure_frame(&self.state, frame)?;
        self.write_frame(&wire).await
    }

    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    fn start_upgrade(
        &mut self,
        info: &location_nearby_connections::bandwidth_upgrade_negotiation_frame::UpgradePathInfo,
    ) {
        let ack = info.supports_client_introduction_ack();
        match (
            info.medium(),
            &info.wifi_lan_socket,
            &info.wifi_hotspot_credentials,
        ) {
            (Medium::WifiLan, Some(lan), None) if self.upgrade_over.lan => {
                let Ok(ip) = <[u8; 4]>::try_from(lan.ip_address()) else {
                    return;
                };
                let Some((ip, port)) = upgrade_address(ip.into(), lan.wifi_port()) else {
                    return;
                };
                self.hotspot = false;
                self.upgrade_policy = UpgradeEncryptionPolicy::Encrypted;
                self.spawn_lan_upgrade(ip, port, ack);
            }
            (Medium::WifiHotspot, None, Some(creds)) if self.upgrade_over.hotspot => {
                let Some((gateway, port)) = creds
                    .gateway()
                    .parse()
                    .ok()
                    .and_then(|ip| upgrade_address(ip, creds.port()))
                else {
                    self.join_failed.cancel();
                    return;
                };
                let ssid = creds.ssid();
                let password = creds.password();
                if !(1..=32).contains(&ssid.len())
                    || !(8..=63).contains(&password.len())
                    || ssid.contains('\0')
                    || password.contains('\0')
                {
                    self.join_failed.cancel();
                    return;
                }
                self.hotspot = true;
                self.upgrade_policy = upgrade_encryption_policy(
                    false,
                    info.supports_disabling_encryption(),
                    crate::allow_unencrypted_hotspot(),
                );
                self.spawn_join(
                    ssid.into(),
                    password.into(),
                    u32::try_from(creds.frequency()).ok(),
                    (gateway, port),
                    ack,
                );
            }
            _ => debug!("Ignoring ambiguous or unadvertised upgrade path"),
        }
    }

    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    fn spawn_join(
        &mut self,
        ssid: String,
        password: String,
        mhz: Option<u32>,
        address: (std::net::Ipv4Addr, u16),
        expect_ack: bool,
    ) {
        let Some(upgrade_tx) = self.upgrade_tx.clone() else {
            return;
        };
        self.join_started = true;
        let endpoint_id = String::from_utf8_lossy(&self.endpoint_id).to_string();
        let unencrypted = self.upgrade_policy == UpgradeEncryptionPolicy::AllowUnencryptedHotspot;
        let ready = self.join_ready.clone();
        let failed = self.join_failed.clone();
        let joined_ap = self.joined_ap.clone();
        let cancel = self.join_cancel.clone();
        let accepted = self.accepted.clone();

        self.join_handle = Some(tokio::spawn(async move {
            info!("Bandwidth upgrade: joining the peer's hotspot (background)");
            // Not raced against `cancel`: the join watches it itself and ends
            // promptly, and it must get to record a network it did join, or
            // nothing would ever leave it.
            match crate::hdl::join(&ssid, &password, mhz, accepted, cancel.clone()).await {
                Ok(joined) => match joined_ap.lock() {
                    Ok(mut slot) => *slot = Some(joined),
                    Err(e) => warn!("Bandwidth upgrade: could not record the join: {e}"),
                },
                Err(e) => {
                    warn!("Bandwidth upgrade: join failed, staying on BLE: {e}");
                    failed.cancel();
                    return;
                }
            }

            let run = async {
                #[cfg(target_os = "linux")]
                let socket = {
                    let socket = joined_ap
                        .lock()
                        .map_err(|_| anyhow!("hotspot state unavailable"))?
                        .as_ref()
                        .ok_or_else(|| anyhow!("no joined hotspot"))?
                        .socket_for(address.0)?;
                    socket.connect(address.into()).await?
                };
                #[cfg(target_os = "windows")]
                let socket = {
                    if !crate::hdl::wait_for_route(address.0).await {
                        return Err(anyhow!("no route to hotspot"));
                    }
                    tokio::net::TcpStream::connect(address).await?
                };
                introduce_over_upgraded_socket(
                    socket,
                    endpoint_id,
                    unencrypted,
                    expect_ack,
                    upgrade_tx,
                )
                .await
            };
            tokio::select! {
                result = tokio::time::timeout(Duration::from_secs(5), run) => match result {
                    Ok(Ok(())) => ready.cancel(),
                    _ => {
                        warn!("Bandwidth upgrade: hotspot connection or introduction failed");
                        failed.cancel();
                    }
                },
                _ = cancel.cancelled() => {}
            }
        }));
    }

    /// Take a WIFI_LAN upgrade the peer offered: connect straight to its LAN
    /// socket and hand the transport the result.
    ///
    /// This is the phone-on-WiFi case. The phone hosts a WiFi-LAN listener at its
    /// own LAN address and sends UPGRADE_PATH_AVAILABLE with that ip:port. We
    /// already reach it over Ethernet, so unlike `spawn_join` there is nothing to
    /// associate - just a second TCP connection over the route we have. Because
    /// no adapter state changes, `joined_ap` stays false and cleanup leaves WiFi
    /// alone.
    ///
    /// Everything after the connect - CLIENT_INTRODUCTION, the ACK, the handoff,
    /// `join_ready`, and the switch the main loop drives off it - is identical to
    /// the hotspot path, because the bandwidth-upgrade protocol is the same
    /// regardless of which medium carries it.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    fn spawn_lan_upgrade(&mut self, ip: std::net::Ipv4Addr, port: u16, expect_ack: bool) {
        if self.join_started {
            return;
        }
        let Some(upgrade_tx) = self.upgrade_tx.clone() else {
            return;
        };
        self.join_started = true;
        let endpoint_id = String::from_utf8_lossy(&self.endpoint_id).to_string();
        let failed = self.join_failed.clone();
        let ready = self.join_ready.clone();
        let cancel = self.join_cancel.clone();

        self.join_handle = Some(tokio::spawn(async move {
            let run = async {
                info!("Bandwidth upgrade: connecting to the peer's LAN socket {ip}:{port} (background)");
                // One connect. The peer logs "Successfully started listening
                // for incoming Wifi Lan connections" before it offers, so the
                // listener is up. It used to retry every 300 ms for 10 s. A
                // connect that fails leaves `join_ready` false and the transfer
                // finishes over BLE, exactly as a failed AP join does.
                let addr = std::net::SocketAddr::from((ip, port));
                let socket = tokio::net::TcpStream::connect(addr)
                    .await
                    .map_err(|e| anyhow!("could not reach {ip}:{port}: {e}"))?;

                introduce_over_upgraded_socket(socket, endpoint_id, false, expect_ack, upgrade_tx)
                    .await
            };

            tokio::select! {
                r = tokio::time::timeout(Duration::from_secs(5), run) => match r {
                    Ok(Ok(())) => ready.cancel(),
                    _ => {
                        warn!("Bandwidth upgrade: LAN connection or introduction failed");
                        failed.cancel();
                    }
                },
                _ = cancel.cancelled() => {
                    info!("Bandwidth upgrade: the transfer ended before the upgrade did");
                }
            }
        }));
    }

    /// Stop any in-flight upgrade and leave the peer's AP if we joined it.
    ///
    /// Called when the transfer ends, by every path that ends it; safe to call
    /// more than once. If a small file finished over BLE while we were still
    /// associating, the join stops before connecting - or leaves again if it
    /// had just connected - instead of joining the phone's network after the
    /// transfer is over. Only then is the adapter disconnected, and only from
    /// the network it joined.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    pub async fn cleanup_upgrade(&mut self) {
        self.join_cancel.cancel();
        // Wait rather than abort: the task must have recorded what it joined.
        // It ends promptly once cancelled.
        if let Some(h) = self.join_handle.take() {
            if let Err(e) = h.await {
                warn!("Bandwidth upgrade: the upgrade task failed: {e}");
            }
        }
        let joined = match self.joined_ap.lock() {
            Ok(mut slot) => slot.take(),
            Err(e) => {
                warn!("Bandwidth upgrade: could not read the join: {e}");
                None
            }
        };
        if let Some(joined) = joined {
            crate::hdl::wifi_disconnect(joined).await;
        }
    }

    /// Give up on the peer's hotspot and ask to move onto the network both
    /// sides are on, if there is one. Without this a large file that started
    /// over BLE for the hotspot's sake would crawl to its end there.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    async fn ask_for_the_shared_network(&mut self) -> Result<(), anyhow::Error> {
        info!("Bandwidth upgrade: no hotspot; asking for the shared network");
        self.cleanup_upgrade().await;
        self.join_cancel = tokio_util::sync::CancellationToken::new();
        self.join_failed = Default::default();
        self.join_ready = Default::default();
        self.join_started = false;
        self.upgrade_over = UpgradeOver {
            hotspot: false,
            lan: true,
        };
        self.send_supported_mediums().await?;
        self.send_upgrade_path_request().await
    }

    /// Only the dedicated bootstrap path can restart on the LAN. It
    /// has not sent a single file chunk, including empty file markers.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    fn upgrade_error(&self) -> anyhow::Error {
        if self.state.state == State::Cancelled {
            anyhow!(crate::errors::AppError::NotAnError)
        } else if self.upgrade_over.hotspot && !self.upgrade_over.lan {
            anyhow!(crate::errors::AppError::NoDirectLink)
        } else {
            anyhow!("could not establish the upgraded channel")
        }
    }

    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    async fn wait_for_direct_link(&mut self) -> Result<(), anyhow::Error> {
        let failed = self.join_failed.clone();
        let deadline = tokio::time::Instant::now() + HOTSPOT_OFFER_BOUND;
        // Covers a scan, association, introduction and channel handoff.
        let overall = deadline + Duration::from_secs(40);
        while !self.upgraded {
            let until = if self.join_started { overall } else { deadline };
            tokio::select! {
                biased;
                _ = failed.cancelled() => return Err(self.upgrade_error()),
                _ = tokio::time::sleep_until(until) => return Err(self.upgrade_error()),
                result = self.await_next_frame() => result?,
            }
        }
        Ok(())
    }

    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    async fn wait_for_socket(&mut self) -> Result<(), anyhow::Error> {
        let timeout = tokio::time::sleep(Duration::from_secs(5));
        tokio::pin!(timeout);
        loop {
            tokio::select! {
                _ = self.join_ready.cancelled() => return Ok(()),
                _ = self.join_failed.cancelled() => return Err(self.upgrade_error()),
                _ = &mut timeout => return Err(self.upgrade_error()),
                msg = self.receiver.recv() => {
                    if msg.is_ok_and(|msg| self.is_cancel_for_us(&msg)) {
                        return self.cancel_by_user().await;
                    }
                }
            }
        }
    }

    /// An introduction ACK is plaintext and cannot establish encryption.
    /// Require a fresh encrypted keepalive echo before sending any file
    /// bytes on a hotspot that advertised optional encryption.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    async fn verify_upgrade(&mut self) -> Result<(), anyhow::Error> {
        let seq = rand::random::<u32>();
        self.probe = Some(seq);
        let verify = async {
            self.encrypt_and_send(&super::keep_alive(false, Some(seq)))
                .await?;
            while self.probe.is_some() {
                self.await_next_frame().await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        match tokio::time::timeout(Duration::from_secs(3), verify).await {
            Ok(result) => result,
            Err(_) if self.state.state == State::Cancelled => {
                Err(anyhow!(crate::errors::AppError::NotAnError))
            }
            Err(_) => {
                warn!("Bandwidth upgrade: no authenticated keepalive echo");
                Err(self.upgrade_error())
            }
        }
    }

    /// Move the stream onto the upgraded socket.
    ///
    /// Called when the peer answers SAFE_TO_CLOSE_PRIOR_CHANNEL - the point at
    /// which both sides have agreed the old channel is drained.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    async fn switch_to_upgraded_medium(&mut self) -> Result<(), anyhow::Error> {
        let Some(switched) = self.switched.clone() else {
            return Err(self.upgrade_error());
        };
        let Some(tx) = self.switch_tx.clone() else {
            return Err(self.upgrade_error());
        };
        let wait = switched.notified();
        tokio::pin!(wait);
        wait.as_mut().enable();
        tx.send(self.written).map_err(|_| self.upgrade_error())?;
        let deadline = tokio::time::sleep(Duration::from_secs(20));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                biased;
                _ = &mut wait => break,
                _ = tx.closed() => return Err(self.upgrade_error()),
                _ = &mut deadline => return Err(self.upgrade_error()),
                msg = self.receiver.recv() => {
                    if msg.is_ok_and(|msg| self.is_cancel_for_us(&msg)) {
                        return self.cancel_by_user().await;
                    }
                }
            }
        }

        self.upgraded = true;
        match self.upgrade_policy {
            UpgradeEncryptionPolicy::Encrypted => {}
            UpgradeEncryptionPolicy::AllowUnencryptedHotspot
                if crate::allow_unencrypted_hotspot() =>
            {
                self.unencrypted = true
            }
            UpgradeEncryptionPolicy::AllowUnencryptedHotspot => return Err(self.upgrade_error()),
            UpgradeEncryptionPolicy::VerifyEncryptedHotspot => self.verify_upgrade().await?,
        }
        // Back to large chunks. 32 KB was chosen so a BLE write couldn't
        // monopolise the loop for 25s; on WiFi that small size caps us at
        // ~40 KB/s, because the per-chunk fixed cost (encrypt, UI update,
        // keepalive service) dominates - roughly one chunk a second regardless
        // of link speed. A 512 KB chunk amortises that overhead ~16x.
        self.chunk_size = 512 * 1024;
        if self.state.state == State::SendingFiles {
            self.update_state(|_| {}, true).await;
        }
        info!(
            "Bandwidth upgrade: switched to the new medium ({}); raising chunk size",
            if self.unencrypted {
                "unencrypted hotspot, allowed by setting"
            } else {
                "encrypted"
            }
        );
        Ok(())
    }

    /// Tell the peer which upgrade mediums we support.
    ///
    /// WIFI_HOTSPOT first: over BLE the peer has no network, so the only medium
    /// either side can bring up is an access point. Whether *it* hosts one and
    /// we join, or it takes the one we host, both need this in the negotiated
    /// set - and without an answer here the set collapses to WIFI_LAN, which a
    /// phone with WiFi off cannot host.
    async fn send_supported_mediums(&mut self) -> Result<(), anyhow::Error> {
        use crate::location_nearby_connections::bandwidth_upgrade_retry_frame::Medium;
        use crate::location_nearby_connections::BandwidthUpgradeRetryFrame;

        let mediums = [
            (self.upgrade_over.hotspot, Medium::WifiHotspot),
            (self.upgrade_over.lan, Medium::WifiLan),
        ]
        .into_iter()
        .filter_map(|(on, medium)| on.then_some(medium.into()))
        .collect();

        let frame = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::BandwidthUpgradeRetry.into(),
                ),
                bandwidth_upgrade_retry: Some(BandwidthUpgradeRetryFrame {
                    supported_medium: mediums,
                    is_request: Some(false),
                }),
                ..Default::default()
            }),
        };
        self.encrypt_and_send(&frame).await?;
        info!("Bandwidth upgrade: replied with our supported mediums");
        Ok(())
    }

    /// Tell the peer the prior (BLE) channel may be closed. The last thing that
    /// goes over it.
    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    async fn send_safe_to_close_prior_channel(&mut self) -> Result<(), anyhow::Error> {
        use crate::location_nearby_connections::bandwidth_upgrade_negotiation_frame::EventType;
        use crate::location_nearby_connections::BandwidthUpgradeNegotiationFrame;

        let frame = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::BandwidthUpgradeNegotiation
                        .into(),
                ),
                bandwidth_upgrade_negotiation: Some(BandwidthUpgradeNegotiationFrame {
                    event_type: Some(EventType::SafeToClosePriorChannel.into()),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };
        self.encrypt_and_send(&frame).await?;
        info!("Bandwidth upgrade: sent SAFE_TO_CLOSE_PRIOR_CHANNEL");
        Ok(())
    }

    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    async fn send_upgrade_path_request(&mut self) -> Result<(), anyhow::Error> {
        use crate::location_nearby_connections::bandwidth_upgrade_negotiation_frame::EventType;
        use crate::location_nearby_connections::bandwidth_upgrade_negotiation_frame::upgrade_path_info::{
            Medium, UpgradePathRequest,
        };
        use crate::location_nearby_connections::bandwidth_upgrade_negotiation_frame::UpgradePathInfo;
        use crate::location_nearby_connections::BandwidthUpgradeNegotiationFrame;

        // Naming the medium and our end of it is what gets an answer while the
        // user on the other side is still deciding.
        let mediums: Vec<i32> = [
            (self.upgrade_over.hotspot, Medium::WifiHotspot),
            (self.upgrade_over.lan, Medium::WifiLan),
        ]
        .into_iter()
        .filter_map(|(on, medium)| on.then_some(medium.into()))
        .collect();

        let frame = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::BandwidthUpgradeNegotiation
                        .into(),
                ),
                bandwidth_upgrade_negotiation: Some(BandwidthUpgradeNegotiationFrame {
                    event_type: Some(EventType::UpgradePathRequest.into()),
                    upgrade_path_info: Some(UpgradePathInfo {
                        medium: mediums.first().copied(),
                        upgrade_path_request: Some(UpgradePathRequest {
                            mediums,
                            medium_meta_data: Some(self.medium_metadata()),
                        }),
                        ..Default::default()
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            }),
        };

        self.encrypt_and_send(&frame).await?;
        info!("Bandwidth upgrade: asked the peer for an upgrade path");
        Ok(())
    }

    async fn send_frame(&mut self, data: Vec<u8>) -> Result<(), anyhow::Error> {
        let mut wire = Vec::with_capacity(data.len() + 4);
        wire.extend_from_slice(&u32::try_from(data.len())?.to_be_bytes());
        wire.extend_from_slice(&data);
        self.write_frame(&wire).await
    }

    async fn write_frame(&mut self, wire: &[u8]) -> Result<(), anyhow::Error> {
        self.socket.write_all(wire).await?;
        self.socket.flush().await?;
        #[cfg(all(
            feature = "experimental",
            any(target_os = "windows", target_os = "linux")
        ))]
        {
            self.written += wire.len() as u64;
        }

        Ok(())
    }

    async fn get_server_seq_inc(&mut self) -> i32 {
        self.update_state(
            |e| {
                e.server_seq += 1;
            },
            false,
        )
        .await;

        self.state.server_seq
    }

    async fn get_client_seq_inc(&mut self) -> i32 {
        self.update_state(
            |e| {
                e.client_seq += 1;
            },
            false,
        )
        .await;

        self.state.client_seq
    }

    fn route(&self) -> crate::channel::SendRoute {
        use crate::channel::SendRoute;
        #[cfg(all(
            feature = "experimental",
            any(target_os = "windows", target_os = "linux")
        ))]
        if self.upgrade_tx.is_some() {
            if !self.upgraded {
                return if self.upgrade_over.hotspot && !self.upgrade_over.lan {
                    SendRoute::JoiningHotspot
                } else {
                    SendRoute::Bluetooth
                };
            }
            if self.hotspot {
                return if self.unencrypted {
                    SendRoute::WifiOnlyHotspot
                } else {
                    SendRoute::EncryptedHotspot
                };
            }
        }
        SendRoute::Lan
    }

    /// This transfer as the front end sees it.
    fn state_message(&self) -> ChannelMessage {
        ChannelMessage {
            id: self.state.id.clone(),
            direction: ChannelDirection::LibToFront,
            rtype: Some(crate::channel::TransferType::Outbound),
            route: (self.state.state == State::SendingFiles).then(|| self.route()),
            state: Some(self.state.state.clone()),
            meta: self.state.transfer_metadata.clone(),
            ..Default::default()
        }
    }

    fn publish_progress(&mut self) {
        if self.state.progress_due(std::time::Instant::now()) {
            crate::channel::publish_progress(self.state_message());
        }
    }

    async fn update_state<F>(&mut self, f: F, inform: bool)
    where
        F: FnOnce(&mut InnerState),
    {
        f(&mut self.state);

        if !inform {
            return;
        }

        let message = self.state_message();
        if let Some(route) = message.route {
            info!(target: "rqs_lib::transport", "Sending via {route:?}");
        }
        let _ = self.sender.send(message);
        if matches!(
            self.state.state,
            State::Finished | State::Cancelled | State::Rejected | State::Disconnected
        ) {
            crate::channel::clear_progress(&self.state.id);
        }
        // Let the receivers run before the next update. This was a 10us sleep,
        // which tokio rounds up to a whole millisecond per update; yielding
        // hands the turn over without a timer.
        tokio::task::yield_now().await;
    }
}

#[cfg(all(
    test,
    feature = "experimental",
    any(target_os = "windows", target_os = "linux")
))]
mod tests {
    use super::*;
    use crate::utils::DeviceType;

    /// A decline on the receiver is Rejected, which the UI shows as "Transfer
    /// rejected"; the other refusals are failures and stay Disconnected.
    #[tokio::test]
    async fn a_decline_is_rejected_and_other_refusals_are_failures() {
        use crate::sharing_nearby::connection_response_frame::Status;

        for (status, expected) in [
            (Status::Reject, State::Rejected),
            (Status::NotEnoughSpace, State::Disconnected),
            (Status::UnsupportedAttachmentType, State::Disconnected),
            (Status::TimedOut, State::Disconnected),
        ] {
            let (ours, _theirs) = tokio::io::duplex(64 * 1024);
            let mut or = OutboundRequest::new(
                *b"abcd",
                ours,
                "send-1".to_owned(),
                tokio::sync::broadcast::channel(16).0,
                OutboundPayload::Text("hello".to_owned()),
                RemoteDeviceInfo {
                    name: "peer".to_owned(),
                    device_type: DeviceType::Laptop,
                },
            );
            or.state.state = State::SentIntroduction;

            let answer = sharing_nearby::V1Frame {
                r#type: Some(sharing_nearby::v1_frame::FrameType::Response.into()),
                connection_response: Some(sharing_nearby::ConnectionResponseFrame {
                    status: Some(status.into()),
                }),
                ..Default::default()
            };
            let ended = or.process_consent(&answer).await;
            assert!(matches!(
                ended
                    .expect_err("a refusal ends the transfer")
                    .downcast_ref(),
                Some(crate::errors::AppError::NotAnError)
            ));
            assert_eq!(or.state.state, expected, "for {status:?}");
        }
    }

    /// Waiting for the peer to release the old channel used to ignore Cancel
    /// until a frame arrived. With no frame coming at all, Cancel has to end
    /// the wait on its own.
    #[tokio::test]
    async fn cancel_ends_the_wait_for_the_medium_switch() {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let ui = tokio::sync::broadcast::channel(16).0;
        let mut or = OutboundRequest::new(
            *b"abcd",
            ours,
            "send-1".to_owned(),
            ui.clone(),
            OutboundPayload::Text("hello".to_owned()),
            RemoteDeviceInfo {
                name: "peer".to_owned(),
                device_type: DeviceType::Laptop,
            },
        );

        // Someone else's cancel must not stop this transfer.
        let cancel = |id: &str| ChannelMessage {
            id: id.to_owned(),
            direction: ChannelDirection::FrontToLib,
            action: Some(ChannelAction::CancelTransfer),
            ..Default::default()
        };
        ui.send(cancel("send-2")).unwrap();
        ui.send(cancel("send-1")).unwrap();

        // The timeout only turns a hang into a failure.
        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), or.await_next_frame())
            .await
            .expect("Cancel did not end the wait");
        let err = ended.expect_err("the wait should end the transfer");
        assert!(matches!(
            err.downcast_ref(),
            Some(crate::errors::AppError::NotAnError)
        ));
        assert_eq!(or.state.state, State::Cancelled);
        drop(theirs);
    }

    fn sender_with_everything_sent() -> (
        OutboundRequest<tokio::io::DuplexStream>,
        tokio::io::DuplexStream,
    ) {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let mut or = OutboundRequest::new(
            *b"abcd",
            ours,
            "send-1".to_owned(),
            tokio::sync::broadcast::channel(16).0,
            OutboundPayload::Text("hello".to_owned()),
            RemoteDeviceInfo {
                name: "peer".to_owned(),
                device_type: DeviceType::Laptop,
            },
        );
        or.state.state = State::SendingFiles;
        or.await_peer_hang_up();
        (or, theirs)
    }

    /// Writing the last byte is not delivery. The receiver closing the
    /// connection afterwards is what confirms it, and only that is Finished.
    #[tokio::test]
    async fn the_receivers_close_after_the_last_byte_is_finished() {
        let (mut or, theirs) = sender_with_everything_sent();
        drop(theirs);

        // The timeout only turns a hang into a failure.
        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), or.handle())
            .await
            .expect("the close was not read");
        assert!(matches!(
            ended
                .expect_err("the close should end the session")
                .downcast_ref(),
            Some(crate::errors::AppError::NotAnError)
        ));
        assert_eq!(or.state.state, State::Finished);
    }

    /// A receiver that never confirms did not get the data: a phone that
    /// discarded every frame after an upgrade behaved exactly like this.
    #[tokio::test]
    async fn no_confirmation_after_the_last_byte_is_not_finished() {
        let (mut or, _theirs) = sender_with_everything_sent();
        // Skip the grace period rather than wait it out.
        or.hang_up_deadline = Some(tokio::time::Instant::now());

        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), or.handle())
            .await
            .expect("the grace period did not end the session");
        assert!(ended.is_err());
        assert_eq!(or.state.state, State::Disconnected);
    }

    /// A peer that hangs up in the middle of the handshake ends the transfer
    /// as Disconnected. It used to end it with the state untouched, so the UI
    /// kept showing the last handshake step forever.
    #[tokio::test]
    async fn hang_up_during_the_handshake_reports_disconnected() {
        use tokio::io::AsyncWriteExt;

        let (ours, mut theirs) = tokio::io::duplex(64 * 1024);
        let ui = tokio::sync::broadcast::channel(16).0;
        let mut or = OutboundRequest::new(
            *b"abcd",
            ours,
            "send-1".to_owned(),
            ui,
            OutboundPayload::Text("hello".to_owned()),
            RemoteDeviceInfo {
                name: "peer".to_owned(),
                device_type: DeviceType::Laptop,
            },
        );
        or.state.state = State::SentConnectionResponse;

        // What a phone sends to hang up: a plaintext DISCONNECTION, length
        // prefixed like every frame.
        let bye = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::Disconnection.into(),
                ),
                disconnection: Some(location_nearby_connections::DisconnectionFrame::default()),
                ..Default::default()
            }),
        }
        .encode_to_vec();
        theirs
            .write_all(&(bye.len() as u32).to_be_bytes())
            .await
            .unwrap();
        theirs.write_all(&bye).await.unwrap();

        // The timeout only turns a hang into a failure.
        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), or.await_next_frame())
            .await
            .expect("the hang-up was not read");
        let err = ended.expect_err("a hang-up should end the transfer");
        assert!(matches!(
            err.downcast_ref(),
            Some(crate::errors::AppError::NotAnError)
        ));
        assert_eq!(or.state.state, State::Disconnected);
    }

    #[test]
    fn bwu_log_summary_omits_sentinel_credentials() {
        use crate::location_nearby_connections::{
            bandwidth_upgrade_negotiation_frame::{
                upgrade_path_info::{Medium, WifiHotspotCredentials},
                EventType, UpgradePathInfo,
            },
            BandwidthUpgradeNegotiationFrame,
        };
        let sentinel_ssid = "SENTINEL-SSID-9f8e7d";
        let sentinel_pass = "SENTINEL-PASS-1a2b3c";
        let sentinel_gw = "198.51.100.77";
        let frame = BandwidthUpgradeNegotiationFrame {
            event_type: Some(EventType::UpgradePathAvailable.into()),
            upgrade_path_info: Some(UpgradePathInfo {
                medium: Some(Medium::WifiHotspot.into()),
                wifi_hotspot_credentials: Some(WifiHotspotCredentials {
                    ssid: Some(sentinel_ssid.to_owned()),
                    password: Some(sentinel_pass.to_owned()),
                    port: Some(42424),
                    gateway: Some(sentinel_gw.to_owned()),
                    frequency: Some(5200),
                }),
                supports_disabling_encryption: Some(true),
                supports_client_introduction_ack: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        let summary = describe_bwu_frame(&frame);
        assert!(!summary.contains(sentinel_ssid));
        assert!(!summary.contains(sentinel_pass));
        assert!(!summary.contains(sentinel_gw));
        assert!(summary.contains("freq=Some(5200)"));
        assert!(summary.contains("has_hotspot=true"));
        assert!(summary.contains("disable_enc=Some(true)"));
    }

    #[test]
    fn upgrade_policy_keeps_lan_encrypted_and_gates_unencrypted_hotspot() {
        assert_eq!(
            upgrade_encryption_policy(false, true, false),
            UpgradeEncryptionPolicy::VerifyEncryptedHotspot
        );
        assert_eq!(
            upgrade_encryption_policy(false, true, true),
            UpgradeEncryptionPolicy::AllowUnencryptedHotspot
        );
        assert_eq!(
            upgrade_encryption_policy(false, false, false),
            UpgradeEncryptionPolicy::Encrypted
        );
        assert_eq!(
            upgrade_encryption_policy(true, true, true),
            UpgradeEncryptionPolicy::Encrypted
        );
        assert_eq!(
            upgrade_encryption_policy(true, true, false),
            UpgradeEncryptionPolicy::Encrypted
        );
    }

    #[cfg(all(
        feature = "experimental",
        any(target_os = "windows", target_os = "linux")
    ))]
    #[tokio::test]
    async fn unsolicited_hotspot_offer_on_lan_is_ignored() {
        use crate::location_nearby_connections::{
            bandwidth_upgrade_negotiation_frame::{
                upgrade_path_info::Medium, EventType, UpgradePathInfo,
            },
            BandwidthUpgradeNegotiationFrame,
        };
        crate::set_allow_unencrypted_hotspot(false);
        let (client, _server) = tokio::io::duplex(4096);
        let (tx, _rx) = tokio::sync::broadcast::channel(8);
        let mut or = OutboundRequest::new(
            *b"abcd",
            client,
            "test-enc".to_owned(),
            tx,
            crate::hdl::OutboundPayload::Text("hi".to_owned()),
            RemoteDeviceInfo {
                name: "peer".to_owned(),
                device_type: DeviceType::Phone,
            },
        );
        let frame = location_nearby_connections::V1Frame {
            r#type: Some(
                location_nearby_connections::v1_frame::FrameType::BandwidthUpgradeNegotiation
                    .into(),
            ),
            bandwidth_upgrade_negotiation: Some(BandwidthUpgradeNegotiationFrame {
                event_type: Some(EventType::UpgradePathAvailable.into()),
                upgrade_path_info: Some(UpgradePathInfo {
                    medium: Some(Medium::WifiHotspot.into()),
                    supports_disabling_encryption: Some(true),
                    ..Default::default()
                }),
                ..Default::default()
            }),
            ..Default::default()
        };
        or.process_offline_frame(location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(frame),
        })
        .await
        .unwrap();
        assert_eq!(or.upgrade_policy, UpgradeEncryptionPolicy::Encrypted);
        assert!(!or.unencrypted);
        assert!(!or.join_started);
        assert!(!or.join_failed.is_cancelled());
    }

    #[tokio::test]
    async fn payload_transfer_control_ack_does_not_abort_transfer() {
        use crate::location_nearby_connections::payload_transfer_frame::{
            control_message::EventType as ControlEvent, ControlMessage,
        };
        let (client, _server) = tokio::io::duplex(4096);
        let (tx, _rx) = tokio::sync::broadcast::channel(8);
        let mut or = OutboundRequest::new(
            *b"abcd",
            client,
            "test-ctrl-ack".to_owned(),
            tx,
            crate::hdl::OutboundPayload::Text("hi".to_owned()),
            RemoteDeviceInfo {
                name: "peer".to_owned(),
                device_type: DeviceType::Phone,
            },
        );
        or.state.state = State::SendingFiles;
        let frame = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::PayloadTransfer.into(),
                ),
                payload_transfer: Some(PayloadTransferFrame {
                    packet_type: Some(PacketType::Control.into()),
                    payload_header: None,
                    payload_chunk: None,
                    control_message: Some(ControlMessage {
                        event: Some(ControlEvent::PayloadReceivedAck.into()),
                        offset: Some(1024),
                    }),
                }),
                ..Default::default()
            }),
        };
        or.process_offline_frame(frame).await.unwrap();
        assert_eq!(or.state.state, State::SendingFiles);
    }

    #[tokio::test]
    async fn payload_transfer_control_cancel_ends_cleanly() {
        use crate::location_nearby_connections::payload_transfer_frame::{
            control_message::EventType as ControlEvent, ControlMessage,
        };
        let (client, _server) = tokio::io::duplex(4096);
        let (tx, _rx) = tokio::sync::broadcast::channel(8);
        let mut or = OutboundRequest::new(
            *b"abcd",
            client,
            "test-ctrl-cancel".to_owned(),
            tx,
            crate::hdl::OutboundPayload::Text("hi".to_owned()),
            RemoteDeviceInfo {
                name: "peer".to_owned(),
                device_type: DeviceType::Phone,
            },
        );
        or.state.state = State::SendingFiles;
        let frame = location_nearby_connections::OfflineFrame {
            version: Some(location_nearby_connections::offline_frame::Version::V1.into()),
            v1: Some(location_nearby_connections::V1Frame {
                r#type: Some(
                    location_nearby_connections::v1_frame::FrameType::PayloadTransfer.into(),
                ),
                payload_transfer: Some(PayloadTransferFrame {
                    packet_type: Some(PacketType::Control.into()),
                    payload_header: None,
                    payload_chunk: None,
                    control_message: Some(ControlMessage {
                        event: Some(ControlEvent::PayloadCanceled.into()),
                        offset: Some(0),
                    }),
                }),
                ..Default::default()
            }),
        };
        let err = or.process_offline_frame(frame).await.unwrap_err();
        assert!(matches!(
            err.downcast_ref(),
            Some(crate::errors::AppError::NotAnError)
        ));
        assert_eq!(or.state.state, State::Cancelled);
    }

    #[tokio::test]
    async fn invalid_or_truncated_final_frame_is_not_confirmation() {
        for data in [&[0u8, 0][..], &[0, 0, 0, 2, 42], &[0, 0, 0, 0], &[255; 4]] {
            let (mut sender, mut peer) = sender_with_everything_sent();
            peer.write_all(data).await.unwrap();
            drop(peer);
            let error = sender.handle().await.unwrap_err();
            assert!(error.is::<std::io::Error>());
            assert_ne!(sender.state.state, State::Finished);
        }
    }

    fn bootstrap() -> (
        OutboundRequest<tokio::io::DuplexStream>,
        tokio::io::DuplexStream,
    ) {
        let (mut sender, peer) = sender_with_everything_sent();
        sender.hang_up_deadline = None;
        sender.upgrade_over = UpgradeOver {
            hotspot: true,
            lan: false,
        };
        sender.upgrade_policy = UpgradeEncryptionPolicy::VerifyEncryptedHotspot;
        sender.state.encryption_done = true;
        sender.state.encrypt_key = Some(vec![1; 32]);
        sender.state.decrypt_key = Some(vec![1; 32]);
        sender.state.send_hmac_key = Some(vec![2; 32]);
        sender.state.recv_hmac_key = Some(vec![2; 32]);
        (sender, peer)
    }

    #[tokio::test]
    async fn plaintext_and_wrong_sequence_do_not_confirm_encryption() {
        let (mut sender, _peer) = bootstrap();
        sender.probe = Some(1);
        // Observed after both failed S25 handoffs.
        sender
            .handle_frame(vec![8, 1, 18, 8, 8, 5, 50, 4, 8, 0, 16, 1])
            .await
            .unwrap();
        sender
            .handle_frame(super::super::keep_alive(true, Some(1)).encode_to_vec())
            .await
            .unwrap();
        assert_eq!(sender.probe, Some(1));
        assert_eq!(sender.state.client_seq, 0);
        assert_eq!(sender.state.server_seq, 0);
        let response = |state: &InnerState, n| {
            super::super::crypto::secure_frame(state, &super::super::keep_alive(true, Some(n)))
                .unwrap()[4..]
                .to_vec()
        };
        sender.state.server_seq = 1;
        let mut corrupted = response(&sender.state, 1);
        *corrupted.last_mut().unwrap() ^= 1;
        assert!(sender.handle_frame(corrupted).await.is_err());
        assert_eq!(sender.probe, Some(1));
        sender
            .handle_frame(response(&sender.state, 2))
            .await
            .unwrap();
        assert_eq!(sender.probe, Some(1));
        sender.state.server_seq = 2;
        sender
            .handle_frame(response(&sender.state, 1))
            .await
            .unwrap();
        assert_eq!(sender.probe, None);
        // ACKs must not generate more ACKs.
        assert_eq!(sender.state.server_seq, 2);
        assert!(!sender.unencrypted);
    }

    #[tokio::test]
    async fn authenticated_probe_round_trips_without_advancing_twice() {
        let (mut sender, peer) = bootstrap();
        let mut receiver = crate::hdl::InboundRequest::new(
            peer,
            "peer".into(),
            tokio::sync::broadcast::channel(16).0,
        );
        receiver.state.state = State::ReceivingFiles;
        receiver.state.encryption_done = true;
        receiver.state.encrypt_key = sender.state.decrypt_key.clone();
        receiver.state.decrypt_key = sender.state.encrypt_key.clone();
        receiver.state.send_hmac_key = sender.state.recv_hmac_key.clone();
        receiver.state.recv_hmac_key = sender.state.send_hmac_key.clone();
        let (sent, received) = tokio::join!(sender.verify_upgrade(), receiver.handle());
        sent.unwrap();
        received.unwrap();
        assert_eq!((sender.state.client_seq, sender.state.server_seq), (1, 1));
        assert_eq!(sender.probe, None);
        assert!(!sender.unencrypted);
    }

    #[tokio::test]
    async fn a_dead_pump_cannot_hang_the_switch() {
        for closed_at_start in [false, true] {
            let (mut sender, _peer) = bootstrap();
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
            sender.switch_tx = Some(tx);
            sender.switched = Some(Default::default());
            if closed_at_start {
                drop(rx);
            } else {
                tokio::spawn(async move { rx.recv().await });
            }
            let err =
                tokio::time::timeout(Duration::from_secs(1), sender.switch_to_upgraded_medium())
                    .await
                    .unwrap()
                    .unwrap_err();
            assert!(matches!(
                err.downcast_ref(),
                Some(crate::errors::AppError::NoDirectLink)
            ));
            assert!(!sender.upgraded);
        }
    }

    #[tokio::test]
    async fn last_write_before_tcp_ack_waits_for_socket() {
        let (mut sender, _peer) = bootstrap();
        let ready = sender.join_ready.clone();
        tokio::spawn(async move {
            tokio::task::yield_now().await;
            ready.cancel();
        });
        sender.wait_for_socket().await.unwrap();
        assert!(sender.join_ready.is_cancelled());
    }

    #[tokio::test]
    async fn failed_bootstrap_retries_without_sending_any_payload() {
        let (mut sender, mut peer) = bootstrap();
        sender.state.state = State::SentIntroduction;
        sender
            .state
            .transferred_files
            .insert(42, InternalFileInfo::default());
        sender.join_failed.cancel();
        let consent = sharing_nearby::V1Frame {
            r#type: Some(sharing_nearby::v1_frame::FrameType::Response.into()),
            connection_response: Some(sharing_nearby::ConnectionResponseFrame {
                status: Some(sharing_nearby::connection_response_frame::Status::Accept.into()),
            }),
            ..Default::default()
        };
        let err = sender.process_consent(&consent).await.unwrap_err();
        assert!(matches!(
            err.downcast_ref(),
            Some(crate::errors::AppError::NoDirectLink)
        ));
        assert_eq!(sender.written, 0);
        assert_eq!(sender.state.server_seq, 0);
        drop(sender);
        use tokio::io::AsyncReadExt;
        assert_eq!(peer.read(&mut [0]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn cancelled_probe_does_not_fall_back() {
        let (mut sender, _peer) = bootstrap();
        sender
            .sender
            .send(ChannelMessage {
                id: sender.state.id.clone(),
                direction: ChannelDirection::FrontToLib,
                action: Some(ChannelAction::CancelTransfer),
                ..Default::default()
            })
            .unwrap();
        let err = sender.verify_upgrade().await.unwrap_err();
        assert!(matches!(
            err.downcast_ref(),
            Some(crate::errors::AppError::NotAnError)
        ));
        assert_eq!(sender.state.state, State::Cancelled);
    }

    #[test]
    fn no_local_or_invalid_upgrade_destinations() {
        for (ip, port) in [
            ("127.0.0.1", 80),
            ("239.2.3.4", 1),
            ("0.0.0.0", 1),
            ("192.168.1.1", 0),
            ("192.168.1.1", -1),
            ("192.168.1.1", 65536),
        ] {
            assert!(upgrade_address(ip.parse().unwrap(), port).is_none());
        }
        assert!(upgrade_address("192.168.49.1".parse().unwrap(), 8888).is_some());
    }
}
