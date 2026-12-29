//! Sending to a phone over classic Bluetooth.
//!
//! Galaxy phones take a Quick Share connection here: a Galaxy S25 Ultra
//! advertises an L2CAP channel as well, lets us connect to it and then never
//! answers. The advertisement carries the phone's classic address, which does
//! not rotate the way its low energy ones do, and the service is open to
//! devices that are not paired; the session on top does its own encryption.
//!
//! There is no framing to add. The socket carries `[u32 length][OfflineFrame]`
//! messages just as a TCP one does.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context};
use bluer::{l2cap, rfcomm, Address, AddressType};
use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, DuplexStream};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Notify};

use super::blea_l2cap::channel_connected;
use super::blea_recv_linux::splice_upgraded;
use super::blea_send::BleChannel;
use crate::location_nearby_connections::{
    offline_frame, v1_frame, DisconnectionFrame, OfflineFrame, V1Frame,
};

const INNER_NAME: &str = "Rfcomm";

/// The UUID Quick Share registers its RFCOMM service under: version 3, from
/// the name "NearbySharing".
const SERVICE: uuid::Uuid = uuid::uuid!("a82efa21-ae5c-3dde-9bbc-f16da7b16c5a");

/// The fixed L2CAP channel of every device's service directory (SDP).
const SDP_PSM: u16 = 1;

/// How long finding and opening the service may take. A phone out of range
/// takes the kernel longer than anyone wants to wait.
const OPEN_BOUND: Duration = Duration::from_secs(8);

/// How long the phone has to close the Bluetooth link once we have moved off
/// it.
const CLOSE_BOUND: Duration = Duration::from_secs(1);

/// Ask for the RFCOMM channel of `SERVICE`: a ServiceSearchAttributeRequest
/// for its ProtocolDescriptorList (attribute 4).
fn sdp_request() -> Vec<u8> {
    let mut parameters = vec![0x35, 17, 0x1c];
    parameters.extend_from_slice(SERVICE.as_bytes());
    parameters.extend_from_slice(&[0x02, 0x00]); // up to 512 bytes of answer
    parameters.extend_from_slice(&[0x35, 3, 0x09, 0x00, 0x04, 0x00]);
    let mut request = vec![0x06, 0x00, 0x01, 0x00, parameters.len() as u8];
    request.extend(parameters);
    request
}

/// The channel in the answer: the RFCOMM protocol (UUID 3) and the number that
/// follows it.
fn channel_in(answer: &[u8]) -> Option<u8> {
    answer
        .windows(5)
        .find(|w| w[..4] == [0x19, 0x00, 0x03, 0x08])
        .map(|w| w[4])
        .filter(|channel| (1..=30).contains(channel))
}

async fn find_channel(phone: Address) -> Result<u8, anyhow::Error> {
    let directory = l2cap::SocketAddr::new(phone, AddressType::BrEdr, SDP_PSM);
    let sdp = l2cap::SeqPacket::connect(directory).await?;
    channel_connected(&sdp).await?;
    sdp.send(&sdp_request()).await?;
    let mut answer = [0u8; 1024];
    let length = sdp.recv(&mut answer).await?;
    channel_in(&answer[..length]).ok_or_else(|| anyhow!("the phone is not receiving"))
}

/// Connect to the Quick Share service of `phone`.
pub async fn open_rfcomm(phone: Address, queue: usize) -> Result<BleChannel, anyhow::Error> {
    let started = std::time::Instant::now();
    let open = async {
        let channel = find_channel(phone).await.context("service directory")?;
        let stream = rfcomm::Stream::connect(rfcomm::SocketAddr::new(phone, channel)).await?;
        channel_connected(&stream).await?;
        Ok::<_, anyhow::Error>(stream)
    };
    let stream = tokio::time::timeout(OPEN_BOUND, open)
        .await
        .map_err(|_| anyhow!("no answer over classic Bluetooth"))??;
    info!(
        "{INNER_NAME}: connected in {} ms",
        started.elapsed().as_millis()
    );
    Ok(carry(stream, queue))
}

/// Put a transfer on `bluetooth`, ready to move to a faster socket.
pub(super) fn carry(
    bluetooth: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    queue: usize,
) -> BleChannel {
    let (near, far) = tokio::io::duplex(queue);
    let (upgrade_tx, upgrade_rx) = mpsc::unbounded_channel();
    let (switch_tx, switch_rx) = mpsc::unbounded_channel();
    let switched = Arc::new(Notify::new());
    let pump = pump(bluetooth, far, upgrade_rx, switch_rx, switched.clone());
    tokio::spawn(async move {
        if let Err(e) = pump.await {
            warn!("{INNER_NAME}: {e:#}");
        }
    });
    BleChannel {
        stream: near,
        upgrade_tx,
        switch_tx,
        switched,
    }
}

async fn pump(
    bluetooth: impl AsyncRead + AsyncWrite + Send + Unpin + 'static,
    mut far: DuplexStream,
    mut upgrade_rx: mpsc::UnboundedReceiver<TcpStream>,
    mut switch_rx: mpsc::UnboundedReceiver<u64>,
    switched: Arc<Notify>,
) -> Result<(), anyhow::Error> {
    let (mut from_phone, mut to_phone) = tokio::io::split(bluetooth);
    // Bytes taken from the sender so far, to match against the count it gives
    // when it asks to switch.
    let mut taken = 0u64;
    let mut out = [0u8; 8192];
    let mut back = [0u8; 8192];
    loop {
        tokio::select! {
            n = far.read(&mut out) => match n? {
                0 => {
                    to_phone.shutdown().await?;
                    return Ok(());
                }
                n => {
                    taken += n as u64;
                    to_phone.write_all(&out[..n]).await?;
                }
            },
            n = from_phone.read(&mut back) => match n? {
                0 => return Ok(()),
                n => far.write_all(&back[..n]).await?,
            },
            Some(written) = switch_rx.recv() => {
                let socket = upgrade_rx
                    .try_recv()
                    .context("asked to switch with no upgraded socket")?;
                // What was written for this channel is encrypted for it, and
                // the phone reads it nowhere else.
                let mut rest = (&mut far).take(written.saturating_sub(taken));
                tokio::io::copy(&mut rest, &mut to_phone).await?;
                // Without this the phone goes on reading Bluetooth for about
                // ten seconds before it looks at the new socket.
                to_phone.write_all(&goodbye()).await?;
                to_phone.flush().await?;
                tokio::spawn(async move {
                    let mut ignored = tokio::io::sink();
                    let rest = tokio::io::copy(&mut from_phone, &mut ignored);
                    let _ = tokio::time::timeout(CLOSE_BOUND, rest).await;
                    drop(to_phone);
                });
                switched.notify_waiters();
                splice_upgraded(socket, &mut far).await;
                return Ok(());
            }
        }
    }
}

/// An unencrypted DISCONNECTION, which ends a channel the session has left.
fn goodbye() -> Vec<u8> {
    let frame = OfflineFrame {
        version: Some(offline_frame::Version::V1.into()),
        v1: Some(V1Frame {
            r#type: Some(v1_frame::FrameType::Disconnection.into()),
            disconnection: Some(DisconnectionFrame::default()),
            ..Default::default()
        }),
    }
    .encode_to_vec();
    let mut message = (frame.len() as u32).to_be_bytes().to_vec();
    message.extend(frame);
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_directory_request_states_its_own_length() {
        let request = sdp_request();
        assert_eq!(request.len(), 5 + usize::from(request[4]));
        assert_eq!(request[4], 0x1b);
    }

    #[test]
    fn the_channel_comes_out_of_the_answer() {
        let answer = [
            0x07, 0, 1, 0, 20, 0, 17, 0x35, 15, 0x35, 13, 0x09, 0, 4, 0x35, 8, 0x35, 3, 0x19, 1, 0,
            0x35, 5, 0x19, 0, 3, 0x08, 9, 0,
        ];
        assert_eq!(channel_in(&answer), Some(9));
        assert_eq!(channel_in(&answer[..27]), None);
        assert_eq!(channel_in(&[]), None);
    }

    /// Everything written before the switch arrives over Bluetooth, followed by
    /// the goodbye, and everything after it over the new socket.
    #[tokio::test]
    async fn the_switch_neither_loses_nor_misplaces_a_byte() {
        let (ours, mut phone) = tokio::io::duplex(64);
        let mut channel = carry(ours, super::super::blea_send::send_queue(false));
        let before = vec![7u8; 40_000];
        let after = vec![9u8; 100_000];

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socket = TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut wifi, _) = listener.accept().await.unwrap();

        let phone = tokio::spawn(async move {
            let mut read = vec![0; 40_000 + goodbye().len()];
            phone.read_exact(&mut read).await.unwrap();
            read
        });

        channel.stream.write_all(&before).await.unwrap();
        channel.upgrade_tx.send(socket).unwrap();
        let moved = channel.switched.notified();
        tokio::pin!(moved);
        moved.as_mut().enable();
        channel.switch_tx.send(before.len() as u64).unwrap();
        moved.await;
        channel.stream.write_all(&after).await.unwrap();
        drop(channel.stream);

        let over_bluetooth = phone.await.unwrap();
        assert_eq!(over_bluetooth[..40_000], before);
        assert_eq!(over_bluetooth[40_000..], goodbye());
        let mut over_wifi = Vec::new();
        wifi.read_to_end(&mut over_wifi).await.unwrap();
        assert_eq!(over_wifi, after);
    }
}
