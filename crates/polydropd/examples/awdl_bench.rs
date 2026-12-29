#![allow(dead_code)]
#[path = "../src/airdrop/archive.rs"]
mod archive;
#[path = "../src/airdrop/peer.rs"]
mod peer;
#[path = "../src/airdrop/radio.rs"]
mod radio;
#[path = "../src/airdrop/upload.rs"]
mod upload;
use anyhow::{Result, bail, ensure};
use polydrop_dbus::{Device, TransferState};
use std::time::{Duration, Instant};
use tokio::{sync::mpsc, time::timeout};
enum Update {
    Devices(Vec<Device>),
    Started(String),
    Progress(String, u64),
    Ended(String, TransferState, Vec<String>),
}
fn display_name(name: &str) -> String {
    name.to_string()
}
#[tokio::main]
async fn main() -> Result<()> {
    let name = std::env::args()
        .nth(1)
        .expect("usage: awdl_bench EXACT_NAME [MIB]");
    let mib = std::env::args()
        .nth(2)
        .map_or(Ok(64), |n| n.parse::<u64>())?;
    ensure!((1..=1024).contains(&mib));
    let _ = tokio_rustls::rustls::crypto::aws_lc_rs::default_provider().install_default();
    tracing_subscriber::fmt()
        .with_env_filter("awdl_bench=debug")
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();
    ensure!(radio::capability().available && !radio::visible().await?);
    let started = Instant::now();
    radio::start(360).await?;
    println!("AirDrop started in {:?}", started.elapsed());
    let result = tokio::select! {
        r=timeout(Duration::from_secs(340),run(name,mib))=>r.unwrap_or_else(|_|Err(anyhow::anyhow!("transfer timed out"))),
        _=tokio::signal::ctrl_c()=>Ok(()),
    };
    radio::stop().await?;
    result
}
async fn run(name: String, mib: u64) -> Result<()> {
    let index = radio::address()?.scope_id();
    let (tx, mut updates) = mpsc::channel(128);
    let wake = tokio::spawn(peer::wake());
    let search = tokio::spawn(peer::search(index, tx.clone()));
    let opened = Instant::now();
    let found = async {
        loop {
            if search.is_finished() {
                bail!("discovery stopped")
            }
            if let Some(Update::Devices(entries)) = updates.recv().await {
                let mut matching = entries
                    .iter()
                    .filter(|e| e.name == name && e.problem.is_none());
                println!(
                    "Discovery pass. Exact name match {}",
                    entries.iter().any(|e| e.name == name)
                );
                if let Some(d) = matching.next() {
                    ensure!(matching.next().is_none());
                    let a =
                        d.id.strip_prefix("airdrop:")
                            .unwrap()
                            .parse::<std::net::SocketAddrV6>()?;
                    ensure!(a.scope_id() == index && a.ip().is_unicast_link_local());
                    ensure!(a.port() != 8770, "expected Android's advertised port");
                    break Ok::<_, anyhow::Error>(a);
                }
            }
        }
    };
    let addr = timeout(Duration::from_secs(80), found).await??;
    search.abort();
    println!("Found after {:.1?}", opened.elapsed());
    let tmp = tempfile::tempdir()?;
    let bytes = mib << 20;
    let file = tmp
        .path()
        .join(format!("PolyDrop-AirDrop-test-{mib}MiB.bin"));
    use std::io::Read;
    ensure!(
        std::io::copy(
            &mut std::fs::File::open("/dev/urandom")?.take(bytes),
            &mut std::fs::File::create(&file)?
        )? == bytes
    );
    let config = peer::config("PolyDrop benchmark".to_owned())?;
    println!("Sending AirDrop offer to matching S25 only");
    let send = peer::send(
        config,
        addr,
        vec![file.to_string_lossy().into_owned()],
        bytes,
        "bench".into(),
        tx,
    );
    tokio::pin!(send);
    let mut start = None;
    let mut ten = 0;
    loop {
        tokio::select! {
            biased;
            Some(event)=updates.recv()=>match event {
                Update::Started(_)=>{wake.abort();start=Some(Instant::now());println!("Phone accepted");}
                Update::Progress(_,n)=>if n*10/bytes>ten {ten=n*10/bytes; println!("{}%",ten*10);}
                Update::Ended(_,state,_)=>{println!("Result {state:?}");ensure!(state==TransferState::Completed); break}
                _=>{}
            },
            _=&mut send=> {
                match updates.try_recv(){
                    Ok(Update::Ended(_,TransferState::Completed,_))=>break,
                    x=>{if let Ok(Update::Ended(_,state,_))=x{println!("Result {state:?}");}bail!("no delivery confirmation")}
                }
            }
        }
    }
    if let Some(start) = start {
        let s = start.elapsed().as_secs_f64();
        println!("Confirmed {s:.2}s {:.2} MB/s", bytes as f64 / 1e6 / s);
    }
    Ok(())
}
