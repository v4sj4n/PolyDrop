//! Drive Owly's connection and staging APIs so that each prompt, cancellation
//! and progress update belongs to exactly one PolyDrop transfer.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail, ensure};
use owly_airdrop::driver::staging::Staging;
use owly_airdrop::proto::messages::{AskRequest, Offer};
use owly_airdrop::proto::receiver::{Config, Connection, Event};
use polydrop_dbus::{AIRDROP, TransferState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep_until, timeout};
use tokio_rustls::TlsAcceptor;

use super::radio::{Boost, Link};
use super::{Decision, Update, display_name};
use crate::service::Shared;
use crate::state::{ANSWER_SECONDS, Request};

const IDLE: Duration = Duration::from_secs(60);

fn request(id: &str, ask: AskRequest) -> Option<Request> {
    let Offer::Files(files) = ask.offer else {
        return None;
    };
    if ask.transfer_type.as_deref() == Some("links")
        || files.is_empty()
        || files.iter().any(|f| {
            f.is_directory
                || matches!(f.name.as_str(), "" | "." | "..")
                || f.name.contains(['/', '\\'])
                || f.name.chars().any(char::is_control)
        })
    {
        return None;
    }
    let size = files
        .iter()
        .try_fold(0u64, |total, f| total.checked_add(f.size.unwrap_or(0)))?;
    Some(Request {
        protocol: AIRDROP,
        engine_id: id.to_owned(),
        device: display_name(&ask.sender_computer_name),
        files: files.into_iter().map(|f| f.name).collect(),
        size,
        code: None,
    })
}

pub async fn connection(
    stream: TcpStream,
    tls: TlsAcceptor,
    shared: Shared,
    id: String,
    updates: mpsc::Sender<Update>,
) {
    let result = serve(stream, tls, shared, &id, &updates).await;
    if let Err(e) = result {
        tracing::debug!("AirDrop connection {id} failed: {e:#}");
        // Discover-only connections have no transfer and are ignored.
        let _ = updates
            .send(Update::Ended(id, TransferState::Failed, vec![]))
            .await;
    }
}

async fn serve(
    stream: TcpStream,
    tls: TlsAcceptor,
    shared: Shared,
    id: &str,
    updates: &mpsc::Sender<Update>,
) -> Result<()> {
    let mut link = Link::new(&stream);
    let mut boost = None;
    let mut tls = timeout(Duration::from_secs(10), tls.accept(stream)).await??;
    let mut config = Config::new(shared.lock().device_name.clone());
    config.ask_timeout = Duration::from_secs(ANSWER_SECONDS + 1);
    let mut conn = Connection::new(Arc::new(config));
    let mut buf = vec![0; 64 << 10];
    let mut timer = None;
    let mut staging = None;
    let mut accepted = false;
    let mut done = 0;
    let mut asked = false;
    let (tx, mut decisions) = mpsc::unbounded_channel();
    loop {
        while let Some(event) = conn.poll() {
            match event {
                Event::Transmit(data) => {
                    timeout(IDLE, tls.write_all(&data)).await??;
                    timeout(IDLE, tls.flush()).await??;
                }
                Event::Discovered(_) => tracing::debug!("{id} asked for this computer’s name"),
                Event::SetTimer(after) => timer = after.map(|d| Instant::now() + d),
                Event::Ask(ask) => {
                    ensure!(!asked, "Repeated AirDrop request");
                    let Some(request) = request(id, ask) else {
                        conn.decline();
                        continue;
                    };
                    asked = true;
                    updates.send(Update::Request(request, tx.clone())).await?;
                }
                Event::AskWithdrawn | Event::Urls(_) | Event::UploadFailed(_) => {
                    bail!("AirDrop ended")
                }
                Event::UploadStarted => {
                    ensure!(accepted, "Unapproved AirDrop upload");
                    let dir = shared.lock().config.download_dir();
                    staging = Some(Staging::new(&dir).await?);
                    boost = link.take().map(Boost::new);
                }
                Event::CreateDir(_) => bail!("Folders are unsupported"),
                Event::CreateFile(path) => {
                    ensure!(path.components().len() == 1, "Nested upload");
                    staging.as_mut().unwrap().create_file(&path).await?;
                }
                Event::Data(bytes) => {
                    staging.as_mut().unwrap().write(&bytes).await?;
                    done += bytes.len() as u64;
                    let _ = updates.try_send(Update::Progress(id.to_owned(), done));
                }
                Event::EndFile => staging.as_mut().unwrap().end_file().await?,
                Event::UploadComplete => {
                    let paths: Vec<PathBuf> = staging.take().unwrap().finish().await?;
                    conn.finish_upload(Ok(()));
                    drop(boost.take());
                    let paths = paths
                        .into_iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect();
                    updates.send(Update::Progress(id.to_owned(), done)).await?;
                    updates
                        .send(Update::Ended(
                            id.to_owned(),
                            TransferState::Completed,
                            paths,
                        ))
                        .await?;
                    asked = false;
                }
                Event::Close => {
                    ensure!(!asked, "Sender disconnected");
                    return Ok(());
                }
            }
        }
        let idle = Instant::now() + IDLE;
        tokio::select! {
            biased;
            Some(decision) = decisions.recv() => match decision {
                Decision::Accept => { accepted = true; conn.accept(); }
                Decision::Decline => { asked = false; conn.decline(); }
                Decision::Cancel => return Ok(()),
            },
            () = sleep_until(timer.unwrap_or(idle)) => {
                ensure!(timer.take().is_some(), "AirDrop timed out");
                conn.timeout();
            }
            read = tls.read(&mut buf) => match read? {
                0 => conn.receive_eof(),
                n => conn.receive(&buf[..n]),
            }
        }
    }
}
