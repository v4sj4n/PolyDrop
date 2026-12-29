//! Sends one offer over Owly's protocol core. Owly's own driver compresses
//! everything before it asks, which for a video of 1 GB kept the prompt off the
//! other device for seconds. Here the question goes out first, and any
//! compression happens while the person there makes up their mind.

use std::io::{self, Read};
use std::net::SocketAddrV6;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};
use owly_airdrop::driver::sender::{Event, Progress};
use owly_airdrop::driver::tls;
use owly_airdrop::proto::archive::compress::Compressor;
use owly_airdrop::proto::mdns::{SUPPORTS_DVZIP, SUPPORTS_MIXED_TYPES, SUPPORTS_PIPELINING};
use owly_airdrop::proto::sender::{Action, Config, Outcome, Transfer};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{Instant, sleep_until, timeout};
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use super::archive::Archive;
use super::radio::Link;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A receiver that stops reading for this long has gone.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// Tells the compression that nobody is waiting for it, however the send ends.
struct Stop(Arc<AtomicBool>);

impl Drop for Stop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Apple's own format unless the receiver's flags leave it out. Flags that no
/// receiver would send say nothing.
fn compressor(flags: u32) -> Compressor {
    let known = flags & (SUPPORTS_PIPELINING | SUPPORTS_MIXED_TYPES) != 0;
    if known && flags & SUPPORTS_DVZIP == 0 {
        Compressor::Gzip
    } else {
        Compressor::DvZip
    }
}

async fn connect(addr: SocketAddrV6, link: oneshot::Sender<Link>) -> Result<TlsStream<TcpStream>> {
    let connector = TlsConnector::from(tls::client_config(None)?);
    let stream = timeout(CONNECT_TIMEOUT, TcpStream::connect(addr)).await??;
    stream.set_nodelay(true)?;
    if let Some(made) = Link::new(&stream) {
        let _ = link.send(made);
    }
    let connected = connector.connect(tls::server_name(), stream);
    Ok(timeout(CONNECT_TIMEOUT, connected).await??)
}

/// UP-10 allows zero for an unknown total. Supply the actual file sizes
/// separately from the length of the compressed CPIO on the wire. The only
/// variable text is a UUID generated locally, never a user-provided name.
fn upload_head(id: &str, kind: Compressor, wire_len: u64, file_bytes: u64) -> Vec<u8> {
    owly_airdrop::proto::http::post_head(
        "/Upload",
        &[
            ("User-Agent", "AirDrop/1.0"),
            ("TransferID", id),
            ("TotalBytes", &file_bytes.to_string()),
            ("Content-Type", kind.content_type()),
            ("Connection", "keep-alive"),
            ("Content-Length", &wire_len.to_string()),
        ],
    )
}

pub async fn send(
    config: &Config,
    addr: SocketAddrV6,
    paths: Vec<PathBuf>,
    flags: impl Future<Output = u32>,
    events: mpsc::UnboundedSender<Event>,
    link: oneshot::Sender<Link>,
) -> Result<Outcome> {
    let started = Instant::now();
    // File inspection, the peer's format advertisement and TLS setup
    // are independent. No upload bytes go out until /Ask succeeds.
    let inspect = spawn_blocking(move || {
        let archive = Archive::new(&paths)?;
        let packed = archive.is_packed()?;
        io::Result::Ok((Arc::new(archive), packed))
    });
    let (inspected, flags, connected) = tokio::join!(inspect, flags, connect(addr, link));
    let (archive, packed) = inspected??;
    let kind = compressor(flags);
    let tls = connected?;
    tracing::debug!(
        "AirDrop ready for Ask in {:?}, packed={packed}",
        started.elapsed()
    );
    let stop = Stop(Arc::default());
    let mut compressed = (!packed).then(|| {
        let (archive, stop) = (archive.clone(), stop.0.clone());
        spawn_blocking(move || archive.compress(kind, &stop))
    });

    let id = std::fs::read_to_string("/proc/sys/kernel/random/uuid")
        .context("no transfer ID")?
        .trim()
        .to_uppercase();
    // The length goes into the head of the upload, which is made below, once
    // it is known.
    let mut transfer = Transfer::new(config, &id, &archive.offer(), Some((kind, 0)));
    let (mut rd, mut wr) = tokio::io::split(tls);
    let mut buf = vec![0; 16 << 10];
    let mut timer: Option<Instant> = None;
    let mut eof = false;
    let mut sent_at: Option<Instant> = None;
    loop {
        while let Some(action) = transfer.poll() {
            match action {
                Action::Transmit(bytes) => {
                    if let Err(e) = write(&mut wr, &bytes).await {
                        tracing::debug!("AirDrop write failed: {e}");
                        transfer.receive_eof();
                    }
                }
                Action::SetTimer(after) => timer = after.map(|d| Instant::now() + d),
                Action::Accepted => {
                    let _ = events.send(Event::Accepted);
                }
                Action::SendUpload(_) => {
                    let prepared = wait_or_abort(
                        body(&archive, kind, compressed.take()),
                        &mut rd,
                        &mut buf,
                        &mut eof,
                        &mut timer,
                        &mut transfer,
                        &events,
                    )
                    .await;
                    let (body_rx, len) = match prepared {
                        WaitOutcome::Finished(outcome) => {
                            let _ = timeout(CONNECT_TIMEOUT, wr.shutdown()).await;
                            return Ok(outcome);
                        }
                        WaitOutcome::Ready(res) => res?,
                    };
                    let head = upload_head(&id, kind, len, archive.file_bytes());
                    let uploaded = wait_or_abort(
                        upload(&mut wr, &head, body_rx, len, &events),
                        &mut rd,
                        &mut buf,
                        &mut eof,
                        &mut timer,
                        &mut transfer,
                        &events,
                    )
                    .await;
                    match uploaded {
                        WaitOutcome::Finished(outcome) => {
                            let _ = timeout(CONNECT_TIMEOUT, wr.shutdown()).await;
                            return Ok(outcome);
                        }
                        WaitOutcome::Ready(res) => {
                            match res? {
                                Ok(()) => {
                                    sent_at = Some(Instant::now());
                                    tracing::debug!(
                                        "AirDrop wrote {len} bytes, awaiting the receiver"
                                    );
                                }
                                // The receiver may have refused and closed. Its
                                // answer, if there is one, says why.
                                Err(e) => tracing::debug!("AirDrop upload stopped: {e}"),
                            }
                            transfer.upload_sent();
                        }
                    }
                }
                Action::Done(outcome) => {
                    if let Some(at) = sent_at {
                        tracing::debug!("AirDrop final response after {:?}", at.elapsed());
                    }
                    let _ = timeout(CONNECT_TIMEOUT, wr.shutdown()).await;
                    return Ok(outcome);
                }
            }
        }
        tokio::select! {
            read = rd.read(&mut buf), if !eof => match read {
                Ok(0) | Err(_) => {
                    eof = true;
                    transfer.receive_eof();
                }
                Ok(n) => transfer.receive(&buf[..n]),
            },
            () = sleep_until(timer.unwrap_or_else(Instant::now)), if timer.is_some() => {
                timer = None;
                transfer.timeout();
            }
        }
    }
}

enum WaitOutcome<T> {
    Ready(T),
    Finished(Outcome),
}

/// Drives a blocking upload step while still listening for an early refusal,
/// cancellation, EOF, or timer expiry from the peer.
#[allow(clippy::too_many_arguments)]
async fn wait_or_abort<F, R>(
    fut: F,
    rd: &mut R,
    buf: &mut [u8],
    eof: &mut bool,
    timer: &mut Option<Instant>,
    transfer: &mut Transfer,
    events: &mpsc::UnboundedSender<Event>,
) -> WaitOutcome<F::Output>
where
    F: std::future::Future,
    R: AsyncRead + Unpin,
{
    tokio::pin!(fut);
    loop {
        while let Some(action) = transfer.poll() {
            match action {
                Action::SetTimer(after) => *timer = after.map(|d| Instant::now() + d),
                Action::Accepted => {
                    let _ = events.send(Event::Accepted);
                }
                Action::Done(outcome) => return WaitOutcome::Finished(outcome),
                Action::Transmit(_) | Action::SendUpload(_) => {}
            }
        }
        tokio::select! {
            biased;
            read = rd.read(buf), if !*eof => match read {
                Ok(0) | Err(_) => {
                    *eof = true;
                    transfer.receive_eof();
                }
                Ok(n) => transfer.receive(&buf[..n]),
            },
            () = sleep_until(timer.unwrap_or_else(Instant::now)), if timer.is_some() => {
                *timer = None;
                transfer.timeout();
            }
            out = &mut fut => return WaitOutcome::Ready(out),
        }
    }
}

type Body = mpsc::Receiver<io::Result<Vec<u8>>>;

/// The upload in pieces, read a little ahead of the network, and its length.
async fn body(
    archive: &Arc<Archive>,
    kind: Compressor,
    compressed: Option<JoinHandle<io::Result<(std::fs::File, u64)>>>,
) -> Result<(Body, u64)> {
    let (tx, rx) = mpsc::channel(16);
    let gone = || io::Error::from(io::ErrorKind::BrokenPipe);
    let len = match compressed {
        Some(compressed) => {
            let (mut file, len) = compressed.await??;
            spawn_blocking(move || {
                loop {
                    let mut piece = Vec::with_capacity(64 << 10);
                    let piece = match (&mut file).take(64 << 10).read_to_end(&mut piece) {
                        Ok(0) => return,
                        Ok(_) => Ok(piece),
                        Err(e) => Err(e),
                    };
                    if tx.blocking_send(piece).is_err() {
                        return;
                    }
                }
            });
            len
        }
        None => {
            let archive = archive.clone();
            let len = archive.stored_len(kind);
            spawn_blocking(move || {
                let stored = archive.store(kind, |piece| {
                    tx.blocking_send(Ok(piece)).map_err(|_| gone())
                });
                if let Err(e) = stored {
                    let _ = tx.blocking_send(Err(e));
                }
            });
            len
        }
    };
    Ok((rx, len))
}

/// The outer error is this computer's, such as a file that has gone, and ends
/// the send. The inner one is the connection's.
async fn upload<S: AsyncWrite + Unpin>(
    stream: &mut S,
    head: &[u8],
    mut body: Body,
    total: u64,
    events: &mpsc::UnboundedSender<Event>,
) -> io::Result<io::Result<()>> {
    if let Err(e) = write(stream, head).await {
        return Ok(Err(e));
    }
    let mut sent = 0;
    let mut reported = None;
    while let Some(piece) = body.recv().await {
        let piece = piece?;
        let next = sent + piece.len() as u64;
        if next > total {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "AirDrop archive grew during upload",
            ));
        }
        // Backpressure still applies to each TLS write. Flush the final
        // record before waiting for the HTTP response.
        if let Err(e) = timeout(WRITE_TIMEOUT, stream.write_all(&piece)).await? {
            return Ok(Err(e));
        }
        sent = next;
        if sent == total
            && let Err(e) = timeout(WRITE_TIMEOUT, stream.flush()).await?
        {
            return Ok(Err(e));
        }
        if sent == total
            || reported.is_none_or(|at: Instant| at.elapsed() >= Duration::from_millis(100))
        {
            let _ = events.send(Event::Progress(Progress { sent, total }));
            reported = Some(Instant::now());
        }
    }
    if sent != total {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "AirDrop archive ended prematurely",
        ));
    }
    Ok(Ok(()))
}

async fn write<S: AsyncWrite + Unpin>(stream: &mut S, bytes: &[u8]) -> io::Result<()> {
    let written = async {
        stream.write_all(bytes).await?;
        // tokio-rustls may hold it back otherwise.
        stream.flush().await
    };
    timeout(WRITE_TIMEOUT, written).await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upload_reports_original_and_wire_sizes_separately() {
        for kind in [Compressor::Gzip, Compressor::DvZip] {
            let head = String::from_utf8(upload_head("ABC", kind, 101, 536_870_912)).unwrap();
            assert!(head.contains("\r\nTotalBytes: 536870912\r\n"));
            assert!(head.contains("\r\nContent-Length: 101\r\n"));
            let original = owly_airdrop::proto::sender::upload_head("ABC", kind, 101);
            assert_eq!(upload_head("ABC", kind, 101, 0), original);
        }
    }

    #[tokio::test]
    async fn upload_rejects_short_or_oversized_bodies_and_reports_the_last_byte() {
        for total in [3, 4, 5] {
            let (events, mut progress) = mpsc::unbounded_channel();
            let (tx, rx) = mpsc::channel(4);
            for b in 0..4 {
                tx.send(Ok(vec![b])).await.unwrap();
            }
            drop(tx);
            let mut bytes = Vec::new();
            let result = upload(&mut bytes, b"head", rx, total, &events).await;
            match total {
                4 => {
                    result.unwrap().unwrap();
                    assert_eq!(bytes, b"head\x00\x01\x02\x03");
                    let mut last = 0;
                    while let Ok(Event::Progress(p)) = progress.try_recv() {
                        last = p.sent;
                    }
                    assert_eq!(last, 4);
                }
                _ => {
                    assert!(result.is_err());
                    assert!(bytes.len() <= 4 + total as usize);
                }
            }
        }
    }

    #[test]
    fn gzip_only_for_a_receiver_whose_flags_leave_out_dvzip() {
        // A Galaxy S25 Ultra announces 489.
        assert_eq!(compressor(489), Compressor::Gzip);
        assert_eq!(compressor(0x3fb), Compressor::DvZip);
        assert_eq!(compressor(0), Compressor::DvZip);
    }

    #[tokio::test]
    async fn wait_or_abort_stops_promptly_on_early_http_refusal() {
        let offer = owly_airdrop::proto::messages::Offer::Files(vec![
            owly_airdrop::proto::messages::AskFile {
                name: "file.bin".into(),
                file_type: "public.data".into(),
                size: Some(1_000_000),
                bom_path: "./file.bin".into(),
                is_directory: false,
            },
        ]);
        let config = Config::new("Sender", "012345abcdef");
        let mut transfer = Transfer::new(&config, "ID", &offer, Some((Compressor::DvZip, 100)));
        while transfer.poll().is_some() {}
        // Move transfer to Uploading via 200 Ask response.
        transfer.receive(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        while transfer.poll().is_some() {}

        let (mut rd, mut peer_wr) = tokio::io::duplex(4096);
        let (events, _rx) = mpsc::unbounded_channel();
        let mut buf = vec![0; 1024];
        let mut eof = false;
        let mut timer = None;

        // Receiver refuses immediately while the sender's upload/compression is pending.
        peer_wr
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
        let start = Instant::now();
        let out = wait_or_abort(
            std::future::pending::<()>(),
            &mut rd,
            &mut buf,
            &mut eof,
            &mut timer,
            &mut transfer,
            &events,
        )
        .await;
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(matches!(
            out,
            WaitOutcome::Finished(Outcome::Failed(reason)) if reason.contains("403")
        ));
    }

    #[tokio::test]
    async fn wait_or_abort_stops_promptly_on_peer_eof_during_compression() {
        let offer = owly_airdrop::proto::messages::Offer::Files(vec![
            owly_airdrop::proto::messages::AskFile {
                name: "notes.txt".into(),
                file_type: "public.plain-text".into(),
                size: Some(1_000_000),
                bom_path: "./notes.txt".into(),
                is_directory: false,
            },
        ]);
        let config = Config::new("Sender", "012345abcdef");
        let mut transfer = Transfer::new(&config, "ID", &offer, Some((Compressor::Gzip, 100)));
        while transfer.poll().is_some() {}
        transfer.receive(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        while transfer.poll().is_some() {}

        let (mut rd, peer_wr) = tokio::io::duplex(4096);
        drop(peer_wr);
        let (events, _rx) = mpsc::unbounded_channel();
        let mut buf = vec![0; 1024];
        let mut eof = false;
        let mut timer = None;

        let start = Instant::now();
        let out = wait_or_abort(
            std::future::pending::<()>(),
            &mut rd,
            &mut buf,
            &mut eof,
            &mut timer,
            &mut transfer,
            &events,
        )
        .await;
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(matches!(out, WaitOutcome::Finished(Outcome::Failed(_))));
    }
}
