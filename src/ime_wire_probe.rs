//! Bounded cross-host IME fixture. It uses the Lan Mouse wire format and real
//! authenticated DTLS transport without installing a global keyboard hook.
use crate::{
    crypto,
    ime_remap::ImeRemap,
    listen::{LanMouseListener, ListenEvent},
};
use clap::{Parser, Subcommand};
use futures::StreamExt;
use input_event::{Event, KeyboardEvent, scancode::Linux};
use lan_mouse_proto::{MAX_EVENT_SIZE, Position, ProtoEvent};
use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};
use tokio::{net::UdpSocket, time::timeout};
use webrtc_dtls::{
    config::{Config, ExtendedMasterSecretType},
    conn::DTLSConn,
};
use webrtc_util::Conn;

const DEFAULT_ROUNDS: usize = 3;
const LIMIT: Duration = Duration::from_secs(90);

#[derive(Parser)]
pub struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Fingerprint {
        cert: PathBuf,
    },
    Send {
        destination: SocketAddr,
        cert: PathBuf,
        peer_fingerprint: String,
        #[arg(long, default_value_t = DEFAULT_ROUNDS, value_parser = parse_rounds)]
        rounds: usize,
    },
    Receive {
        port: u16,
        cert: PathBuf,
        peer_fingerprint: String,
        #[arg(long)]
        arm_file: Option<PathBuf>,
        #[arg(long, default_value_t = DEFAULT_ROUNDS, value_parser = parse_rounds)]
        rounds: usize,
    },
}

fn parse_rounds(value: &str) -> Result<usize, String> {
    match value.parse::<usize>() {
        Ok(n @ (3 | 25)) => Ok(n),
        _ => Err("rounds must be 3 or 25".into()),
    }
}

fn event(key: Linux, state: u8) -> Event {
    Event::Keyboard(KeyboardEvent::Key {
        time: 0,
        key: key as u32,
        state,
    })
}
fn tap(key: Linux) -> [Event; 2] {
    [event(key, 1), event(key, 0)]
}

fn fixture(physical: bool, rounds: usize) -> Vec<Event> {
    use Linux::*;
    let mut events = Vec::new();
    for _ in 0..rounds {
        events.extend(tap(if physical { KeyRightalt } else { KeyHanguel }));
        for key in [KeyR, KeyK, KeyS, KeyK] {
            events.extend(tap(key));
        }
        events.extend(tap(KeyHanguel));
        for key in [KeyA, KeyB, KeyC] {
            events.extend(tap(key));
        }
    }
    events
}
fn mapped_fixture(rounds: usize) -> Vec<Event> {
    let mut remap = ImeRemap::default();
    let now = Instant::now();
    fixture(true, rounds)
        .into_iter()
        .enumerate()
        .flat_map(|(i, e)| remap.consume(e, now + Duration::from_millis(i as u64)))
        .collect()
}

pub async fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    match args.command {
        Command::Fingerprint { cert } => {
            println!(
                "{}",
                crypto::certificate_fingerprint(&crypto::load_or_generate_key_and_cert(&cert)?)
            );
            Ok(())
        }
        Command::Send {
            destination,
            cert,
            peer_fingerprint,
            rounds,
        } => timeout(LIMIT, send(destination, &cert, peer_fingerprint, rounds)).await?,
        Command::Receive {
            port,
            cert,
            peer_fingerprint,
            arm_file,
            rounds,
        } => {
            timeout(
                LIMIT,
                receive(port, &cert, peer_fingerprint, arm_file.as_deref(), rounds),
            )
            .await?
        }
    }
}

async fn send(
    destination: SocketAddr,
    cert: &Path,
    peer: String,
    rounds: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let udp = Arc::new(UdpSocket::bind("0.0.0.0:0").await?);
    udp.connect(destination).await?;
    let cfg = Config {
        certificates: vec![crypto::load_certificate(cert)?],
        insecure_skip_verify: true, // self-signed fixture certificates; pin the exact peer below
        extended_master_secret: ExtendedMasterSecretType::Require,
        verify_peer_certificate: Some(Arc::new(move |certs, _| {
            if certs
                .first()
                .is_some_and(|cert| crypto::generate_fingerprint(cert) == peer)
            {
                Ok(())
            } else {
                Err(webrtc_dtls::Error::ErrVerifyDataMismatch)
            }
        })),
        ..Default::default()
    };
    let conn = DTLSConn::new(udp, cfg, true, None).await?;
    let connection = &conn;
    let send = |event: ProtoEvent| async move {
        let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
        connection.send(&buf[..len]).await.map(|_| ())
    };
    let mut buf = [0; MAX_EVENT_SIZE];
    send(ProtoEvent::EnterSession(Position::Left, 1)).await?;
    conn.recv(&mut buf).await?;
    if !matches!(ProtoEvent::try_from(buf)?, ProtoEvent::Ack(1)) {
        return Err(io::Error::other("missing enter ACK").into());
    }
    let events = mapped_fixture(rounds);
    for event in &events {
        send(ProtoEvent::InputSession(*event, 1)).await?;
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    send(ProtoEvent::Leave(1)).await?;
    buf.fill(0);
    conn.recv(&mut buf).await?;
    if !matches!(ProtoEvent::try_from(buf)?, ProtoEvent::Ack(1)) {
        return Err(io::Error::other("missing fixture ACK").into());
    }
    conn.close().await?;
    println!(
        "WIRE_SEND_OK: {} events, {rounds} bidirectional sequences",
        events.len()
    );
    Ok(())
}

async fn receive(
    port: u16,
    cert: &Path,
    peer: String,
    arm_file: Option<&Path>,
    rounds: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut listener = LanMouseListener::new(
        port,
        crypto::load_certificate(cert)?,
        Arc::new(RwLock::new(HashMap::from([(
            peer,
            "ime-wire-probe".into(),
        )]))),
    )
    .await?;
    println!("WIRE_RECEIVER_READY port={port}");
    let expected = fixture(false, rounds);
    let mut events = Vec::new();
    let mut active = None;
    let result = async {
        while let Some(message) = listener.next().await {
            if let ListenEvent::Msg { event, addr } = message {
                match event {
                    ProtoEvent::EnterSession(_, 1) if active.is_none() => {
                        active = Some(addr);
                        listener.reply(addr, ProtoEvent::Ack(1)).await;
                    }
                    ProtoEvent::InputSession(e, 1) if active == Some(addr) => {
                        if expected.get(events.len()) != Some(&e) {
                            return Err(io::Error::other("wire event mismatch").into());
                        }
                        events.push(e);
                    }
                    ProtoEvent::Leave(1) if active == Some(addr) => {
                        if events != expected {
                            return Err(io::Error::other("incomplete wire fixture").into());
                        }
                        listener.reply(addr, ProtoEvent::Ack(1)).await;
                        println!(
                            "WIRE_RECEIVE_OK: {} events, {rounds} bidirectional sequences",
                            events.len()
                        );
                        if let Some(path) = arm_file {
                            replay_hid(&events, path, rounds).await?;
                        }
                        return Ok(());
                    }
                    _ => {}
                }
            }
        }
        Err(io::Error::other("receiver closed before fixture completed").into())
    }
    .await;
    listener.terminate().await;
    result
}

#[cfg(all(target_os = "macos", feature = "macos-vhid"))]
async fn replay_hid(
    events: &[Event],
    arm_file: &Path,
    rounds: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::time::{SystemTime, UNIX_EPOCH};
    fn armed(path: &Path, rounds: usize) -> Option<String> {
        let text = std::fs::read_to_string(path).ok()?;
        let parts: Vec<_> = text.split_whitespace().collect();
        if parts.len() != 5 || parts[1] != "fn-f19" || parts[2].parse::<usize>().ok()? != rounds {
            return None;
        }
        let expiry = parts[4].parse::<u128>().ok()?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis();
        (expiry >= now && expiry <= now + 1000).then(|| parts[0].to_string())
    }
    let mut emulation = input_emulation::InputEmulation::new_vhid_keyboard_probe().await?;
    emulation.create(1).await;
    let result: Result<(), Box<dyn std::error::Error>> = async {
        let id =
            armed(arm_file, rounds).ok_or_else(|| io::Error::other("focus heartbeat missing"))?;
        for event in events {
            if armed(arm_file, rounds).as_ref() != Some(&id) {
                return Err(io::Error::other("focus heartbeat lost").into());
            }
            emulation.consume(*event, 1).await?;
            if let Event::Keyboard(KeyboardEvent::Key { key, state, .. }) = event {
                if *key != Linux::KeyHanguel as u32 {
                    tokio::time::sleep(Duration::from_millis(if *state == 1 { 25 } else { 20 }))
                        .await;
                }
            }
        }
        Ok(())
    }
    .await;
    emulation.terminate().await;
    result?;
    println!("HID_REPLAY_OK: focus-guarded fixture reports sent");
    Ok(())
}
#[cfg(not(all(target_os = "macos", feature = "macos-vhid")))]
async fn replay_hid(
    _events: &[Event],
    _arm_file: &Path,
    _rounds: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    Err(io::Error::other("HID replay requires macOS and the macos-vhid feature").into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_fixture_is_identical_after_remapping() {
        for rounds in [3, 25] {
            assert_eq!(mapped_fixture(rounds), fixture(false, rounds));
        }
    }
}
