//! Send only generated data to one explicitly named, previously identified LAN phone.
use anyhow::{Result, bail, ensure};
use rqs_lib::channel::{ChannelAction, ChannelDirection, ChannelMessage, subscribe_progress};
use rqs_lib::{DeviceType, OutboundPayload, RQS, SendInfo, State, Visibility};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
#[tokio::main]
async fn main() -> Result<()> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let wifi_only = args.len() == 4 && args[3] == "--allow-wifi-only";
    ensure!(
        args.len() == 3 || wifi_only,
        "usage: phone_bench PHONE_NAME PHONE_IPV4 MIB [--allow-wifi-only]"
    );
    rqs_lib::set_allow_unencrypted_hotspot(wifi_only);
    let ip = args[1].parse::<std::net::Ipv4Addr>()?;
    ensure!(ip.is_private(), "expected a private LAN address");
    let mib = args[2].parse::<u64>()?;
    ensure!((1..=1024).contains(&mib));
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();
    let temp = tempfile::tempdir()?;
    let file = temp.path().join(format!("PolyDrop-test-{mib}MiB.bin"));
    std::fs::File::create(&file)?.set_len(mib << 20)?;
    let mut engine = RQS::new(Visibility::Invisible, None, Some(temp.path().to_owned()));
    engine.set_device_name(Some("PolyDrop benchmark".into()));
    engine.set_nearby_alerts(false);
    let mut bus = engine.message_sender.subscribe();
    let mut progress = subscribe_progress();
    let (queue, _alerts) = engine.run().await?;
    let (tx, mut found) = broadcast::channel(32);
    engine.discovery(tx)?;
    println!("Looking for exact name, phone type and previous LAN address");
    let start = Instant::now();
    let device = tokio::time::timeout(Duration::from_secs(100), async {
        loop {
            let d = found.recv().await?;
            if d.name.as_ref() != Some(&args[0]) {
                continue;
            }
            if d.ip.as_deref() != Some(ip.to_string().as_str())
                || !matches!(d.rtype, Some(DeviceType::Phone))
            {
                println!("Name found, awaiting verified LAN record");
                continue;
            }
            let Ok(a) = d.id.parse::<std::net::SocketAddr>() else {
                continue;
            };
            if a.ip() == ip && a.port() != 0 {
                break Ok::<_, anyhow::Error>(d);
            }
        }
    })
    .await??;
    let id = device.id;
    println!("Target matched in {:.2}s", start.elapsed().as_secs_f64());
    let sent = Instant::now();
    queue
        .send(SendInfo {
            id: id.clone(),
            name: args[0].clone(),
            addr: id.clone(),
            ob: OutboundPayload::Files(vec![file.to_string_lossy().into_owned()]),
        })
        .await?;
    let mut accepted = None;
    let mut first = None;
    let mut last = 0;
    let mut cancelled = false;
    let deadline = tokio::time::sleep(Duration::from_secs(155));
    tokio::pin!(deadline);
    let done = loop {
        tokio::select! {
            _=tokio::signal::ctrl_c(),if !cancelled=>{
                engine.message_sender.send(ChannelMessage{id:id.clone(), direction:ChannelDirection::FrontToLib,action:Some(ChannelAction::CancelTransfer),..Default::default()})?;
                cancelled=true;
            }
            _=&mut deadline=> {
                if cancelled {break false}
                engine.message_sender.send(ChannelMessage{id:id.clone(), direction:ChannelDirection::FrontToLib,action:Some(ChannelAction::CancelTransfer),..Default::default()})?;
                cancelled=true;
                deadline.as_mut().reset(tokio::time::Instant::now()+Duration::from_secs(30));
            }
            Ok(())=progress.changed()=>{
                let Some(bytes)=progress.borrow_and_update().get(&id).and_then(|m| m.meta.as_ref()).map(|m|m.ack_bytes) else {continue};
                if bytes>0 && first.is_none() {
                    first=Some(Instant::now());
                    println!("First progress after {:?}",accepted.map(|a: Instant|a.elapsed()));
                }
                let tenth=bytes*10/(mib<<20);
                if tenth>last {
                    last=tenth;
                    println!("{}% after {:?}",tenth*10,accepted.map(|a: Instant|a.elapsed()));
                }
            }
            Ok(m)=bus.recv()=>{
                if m.direction!=ChannelDirection::LibToFront || m.id!=id {continue}
                let Some(state)=m.state else {continue};
                match state {
                    State::SentIntroduction=>{
                        accepted=None;
                        println!("Compare {} after {:.2}s",m.meta.and_then(|m|m.pin_code).unwrap_or_default(),sent.elapsed().as_secs_f64());
                    }
                    State::SendingFiles=>{
                        accepted.get_or_insert_with(Instant::now);
                        println!("Sending via {:?} at {:.2}s",m.route,sent.elapsed().as_secs_f64());
                    }
                    State::Finished | State::Rejected | State::Disconnected | State::Cancelled=>{
                        println!("Result {state:?} after {:.2}s",sent.elapsed().as_secs_f64());
                        break state==State::Finished;
                    }
                    _=>{}
                }
            }
        }
    };
    if let Some(time) = accepted.filter(|_| done) {
        let sec = time.elapsed().as_secs_f64();
        println!(
            "After acceptance {sec:.2}s, {:.2} MB/s",
            (mib << 20) as f64 / sec / 1e6
        );
    }
    if let Some(time) = first.filter(|_| done) {
        let sec = time.elapsed().as_secs_f64();
        println!(
            "First progress to confirmation {sec:.2}s, approx {:.2} MB/s",
            (mib << 20) as f64 / sec / 1e6
        );
    }
    rqs_lib::own_network().await;
    engine.stop().await;
    if !done {
        bail!("no confirmed completion")
    }
    Ok(())
}
