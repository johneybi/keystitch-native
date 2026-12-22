//! Optional bidirectional clipboard sharing over an authenticated TCP/TLS
//! connection on the same numbered port as the independent UDP input service.
mod native;
mod tls;
mod wire;

use crate::{client::ClientManager, crypto};
use std::{
    cell::RefCell,
    collections::HashMap,
    io,
    net::SocketAddr,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::{Semaphore, mpsc, watch},
    task::{JoinHandle, JoinSet, spawn_local},
    time::timeout,
};
use tokio_rustls::{TlsAcceptor, TlsConnector, TlsStream};
use tokio_util::sync::CancellationToken;
use webrtc_dtls::crypto::Certificate;
use wire::Content;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClipboardPeer {
    fingerprint: String,
    addresses: Vec<SocketAddr>,
}
#[derive(Clone, PartialEq, Eq)]
struct Settings {
    port: Option<u16>,
    peers: Vec<ClipboardPeer>,
}
fn snapshot(manager: &ClientManager, port: Option<u16>) -> Settings {
    let mut peers = Vec::new();
    if port.is_some() {
        for (_, config, state) in manager.get_client_states() {
            if !state.active || state.ips.is_empty() {
                continue;
            }
            let Some(fingerprint) = config.peer_fingerprint else {
                continue;
            };
            let mut addresses: Vec<_> = state
                .ips
                .into_iter()
                .map(|ip| SocketAddr::new(ip, config.port))
                .collect();
            addresses.sort_unstable();
            peers.push(ClipboardPeer {
                fingerprint,
                addresses,
            });
        }
        peers.sort_by(|a, b| {
            a.fingerprint
                .cmp(&b.fingerprint)
                .then(a.addresses.cmp(&b.addresses))
        });
    }
    Settings { port, peers }
}

pub(crate) struct ClipboardService {
    desired: watch::Sender<Settings>,
    manager: ClientManager,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}
impl ClipboardService {
    pub(crate) fn new(
        enabled: bool,
        port: u16,
        cert: Certificate,
        trust: tls::Trust,
        manager: ClientManager,
    ) -> Self {
        let (desired, changes) = watch::channel(snapshot(&manager, effective_port(enabled, port)));
        let cancel = CancellationToken::new();
        let child = cancel.clone();
        // Clipboard allocation, TLS and large writes run in their own runtime,
        // completely outside the current-thread input event loop.
        let task =
            tokio::task::spawn_blocking(
                move || match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime.block_on(
                        tokio::task::LocalSet::new()
                            .run_until(supervise(changes, child, cert, trust)),
                    ),
                    Err(error) => log::warn!("clipboard runtime unavailable: {error}"),
                },
            );
        Self {
            desired,
            manager,
            cancel,
            task,
        }
    }
    pub(crate) fn configure(&self, enabled: bool, port: u16) {
        self.update(effective_port(enabled, port));
    }
    pub(crate) fn refresh(&self) {
        let port = self.desired.borrow().port;
        if port.is_some() {
            self.update(port);
        }
    }
    fn update(&self, port: Option<u16>) {
        let next = snapshot(&self.manager, port);
        self.desired.send_if_modified(|current| {
            if *current == next {
                false
            } else {
                *current = next;
                true
            }
        });
    }
    pub(crate) async fn terminate(&mut self) {
        self.cancel.cancel();
        let _ = (&mut self.task).await;
    }
}
impl Drop for ClipboardService {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
fn effective_port(enabled: bool, port: u16) -> Option<u16> {
    (enabled && cfg!(any(windows, target_os = "macos"))).then_some(port)
}

async fn supervise(
    mut changes: watch::Receiver<Settings>,
    cancel: CancellationToken,
    cert: Certificate,
    trust: tls::Trust,
) {
    loop {
        let desired = changes.borrow_and_update().clone();
        if let Some(port) = desired.port {
            let session = cancel.child_token();
            let task = spawn_local(run_network(
                port,
                cert.clone(),
                trust.clone(),
                desired.peers,
                session.clone(),
            ));
            tokio::pin!(task);
            tokio::select! {
                _ = cancel.cancelled() => { session.cancel(); let _ = task.await; return; },
                _ = changes.changed() => { session.cancel(); let _ = task.await; },
                result = &mut task => {
                    if let Ok(Err(e)) = result { log::warn!("clipboard service unavailable: {e}"); }
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = changes.changed() => {},
                        _ = tokio::time::sleep(Duration::from_secs(2)) => {},
                    }
                }
            }
        } else {
            tokio::select! { _ = cancel.cancelled() => return, _ = changes.changed() => {} }
        }
    }
}

type Registry = Rc<RefCell<HashMap<String, Slot>>>;
struct Slot {
    token: Rc<CancellationToken>,
    outgoing: bool,
}
struct Reservation {
    registry: Registry,
    fingerprint: String,
    token: Rc<CancellationToken>,
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.token.cancel();
        let mut peers = self.registry.borrow_mut();
        if peers
            .get(&self.fingerprint)
            .is_some_and(|slot| Rc::ptr_eq(&slot.token, &self.token))
        {
            peers.remove(&self.fingerprint);
        }
    }
}
fn reserve(
    registry: &Registry,
    parent: &CancellationToken,
    local: &str,
    fingerprint: String,
    outgoing: bool,
) -> Option<Reservation> {
    if fingerprint == local {
        return None;
    }
    let preferred_outgoing = local < fingerprint.as_str();
    let mut peers = registry.borrow_mut();
    if let Some(previous) = peers.get(&fingerprint) {
        if previous.outgoing == preferred_outgoing || outgoing != preferred_outgoing {
            return None;
        }
        previous.token.cancel();
    }
    let token = Rc::new(parent.child_token());
    peers.insert(
        fingerprint.clone(),
        Slot {
            token: token.clone(),
            outgoing,
        },
    );
    Some(Reservation {
        registry: registry.clone(),
        fingerprint,
        token,
    })
}
struct Connected(Arc<AtomicUsize>);
impl Connected {
    fn new(count: Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::AcqRel);
        Self(count)
    }
}
impl Drop for Connected {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Clone)]
struct Channels {
    local: watch::Sender<Option<Arc<Content>>>,
    incoming: mpsc::Sender<native::Update>,
    revision: Arc<AtomicU64>,
    connected: Arc<AtomicUsize>,
}
async fn session(
    stream: TlsStream<TcpStream>,
    reservation: Reservation,
    channels: Channels,
) -> io::Result<()> {
    if reservation.token.is_cancelled() {
        return Ok(());
    }
    let _connected = Connected::new(channels.connected.clone());
    let token = reservation.token.as_ref().clone();
    let (mut reader, mut writer) = tokio::io::split(stream);
    let mut local = channels.local.subscribe();
    log::info!("paired clipboard channel connected");
    tokio::select! {
        _ = token.cancelled() => Ok(()),
        result = async {
            loop {
                let (content, revision) = wire::read(&mut reader, &channels.revision).await?;
                log::debug!("clipboard received {} bytes", content.len());
                channels.incoming.send((content, revision, token.clone())).await.map_err(|_| io::Error::other("clipboard worker closed"))?;
            }
        } => result,
        result = async {
            while local.changed().await.is_ok() {
                let content = local.borrow_and_update().clone();
                if let Some(content) = content {
                    wire::write(&mut writer, &content).await?;
                    log::debug!("clipboard sent {} bytes", content.len());
                }
            }
            Ok(())
        } => result,
    }
}

async fn run_network(
    port: u16,
    cert: Certificate,
    trust: tls::Trust,
    outgoing: Vec<ClipboardPeer>,
    cancel: CancellationToken,
) -> io::Result<()> {
    let listener = TcpListener::bind(("0.0.0.0", port)).await?;
    let server = TlsAcceptor::from(tls::server(&cert, trust.clone()).map_err(io::Error::other)?);
    let local_fingerprint = crypto::certificate_fingerprint(&cert);
    let registry: Registry = Default::default();
    let capacity = Arc::new(Semaphore::new(8));
    let (local, _) = watch::channel(None);
    let (incoming, incoming_rx) = mpsc::channel(2);
    let channels = Channels {
        local,
        incoming,
        revision: Default::default(),
        connected: Default::default(),
    };
    let worker = native::start(
        cancel.clone(),
        channels.local.clone(),
        incoming_rx,
        channels.revision.clone(),
        channels.connected.clone(),
    );
    let mut tasks = JoinSet::new();
    let mut reconnect = tokio::time::interval(Duration::from_secs(2));
    reconnect.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let result = loop {
        tokio::select! {
            _ = cancel.cancelled() => break Ok(()),
            accepted = listener.accept() => {
                let (socket, _) = match accepted { Ok(pair) => pair, Err(e) => break Err(e) };
                let Ok(permit) = capacity.clone().try_acquire_owned() else { continue; };
                let (acceptor, registry, channels, trust, local, cancel) = (server.clone(), registry.clone(), channels.clone(), trust.clone(), local_fingerprint.clone(), cancel.clone());
                tasks.spawn_local(async move {
                    let _permit = permit;
                    let Ok(Ok(stream)) = timeout(Duration::from_secs(5), acceptor.accept(socket)).await else { return; };
                    if stream.get_ref().1.alpn_protocol() != Some(tls::ALPN) { return; }
                    let Some(fingerprint) = stream.get_ref().1.peer_certificates().and_then(|chain| chain.first()).map(|cert| crypto::generate_fingerprint(cert)) else { return; };
                    if !trust.read().expect("pairing lock").contains_key(&fingerprint) { return; }
                    let Some(reservation) = reserve(&registry, &cancel, &local, fingerprint, false) else { return; };
                    if let Err(e) = session(stream.into(), reservation, channels).await { log::debug!("clipboard session ended: {e}"); }
                });
            },
            _ = reconnect.tick() => {
                for (fingerprint, slot) in registry.borrow().iter() {
                    if !trust.read().expect("pairing lock").contains_key(fingerprint) { slot.token.cancel(); }
                }
                for peer in &outgoing {
                    let fingerprint = peer.fingerprint.clone();
                    if registry.borrow().contains_key(&fingerprint) || !trust.read().expect("pairing lock").contains_key(&fingerprint) { continue; }
                    let Ok(permit) = capacity.clone().try_acquire_owned() else { break; };
                    let Some(reservation) = reserve(&registry, &cancel, &local_fingerprint, fingerprint.clone(), true) else { continue; };
                    let cert = cert.clone(); let trust = trust.clone(); let channels = channels.clone();
                    let addresses = peer.addresses.clone();
                    tasks.spawn_local(async move {
                        let _permit = permit;
                        let Ok(client) = tls::client(&cert, trust, fingerprint) else { return; };
                        let token = reservation.token.clone();
                        for addr in addresses {
                            let connection = tokio::select! {
                                _ = token.cancelled() => return,
                                result = timeout(Duration::from_secs(3), async {
                                    let socket = TcpStream::connect(addr).await?;
                                    TlsConnector::from(client.clone()).connect(rustls::pki_types::ServerName::IpAddress(addr.ip().into()), socket).await
                                }) => result,
                            };
                            if let Ok(Ok(stream)) = connection {
                                if stream.get_ref().1.alpn_protocol() != Some(tls::ALPN) { continue; }
                                if let Err(e) = session(stream.into(), reservation, channels).await { log::debug!("clipboard session ended: {e}"); }
                                return;
                            }
                        }
                    });
                }
            },
            _ = tasks.join_next(), if !tasks.is_empty() => {},
        }
    };
    cancel.cancel();
    tasks.shutdown().await;
    let _ = worker.await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::RwLock;
    fn trust(cert: &Certificate) -> tls::Trust {
        Arc::new(RwLock::new(HashMap::from([(
            crypto::certificate_fingerprint(cert),
            "paired".into(),
        )])))
    }
    fn channels() -> (Channels, mpsc::Receiver<native::Update>) {
        let (local, _) = watch::channel(None);
        let (incoming, rx) = mpsc::channel(2);
        (
            Channels {
                local,
                incoming,
                revision: Default::default(),
                connected: Default::default(),
            },
            rx,
        )
    }
    #[test]
    fn duplicate_connections_keep_one_preferred_direction() {
        let registry: Registry = Default::default();
        let parent = CancellationToken::new();
        let incoming = reserve(&registry, &parent, "a", "b".into(), false).unwrap();
        let outgoing = reserve(&registry, &parent, "a", "b".into(), true).unwrap();
        assert!(incoming.token.is_cancelled());
        drop(incoming);
        assert!(registry.borrow().contains_key("b"));
        assert!(reserve(&registry, &parent, "a", "b".into(), false).is_none());
        drop(outgoing);
        assert!(registry.borrow().is_empty());
    }
    #[tokio::test]
    #[ignore = "uses a temporary mutually authenticated TCP loopback; no system clipboard access"]
    async fn paired_channel_transfers_both_directions_and_rejects_wrong_identity() {
        tokio::task::LocalSet::new()
            .run_until(async {
                let a = Certificate::generate_self_signed(["test".to_owned()]).unwrap();
                let b = Certificate::generate_self_signed(["test".to_owned()]).unwrap();
                let other = Certificate::generate_self_signed(["test".to_owned()]).unwrap();
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = listener.local_addr().unwrap();
                let acceptor = TlsAcceptor::from(tls::server(&b, trust(&a)).unwrap());
                for (expected, client_trust, valid) in [
                    (
                        crypto::certificate_fingerprint(&other),
                        trust(&other),
                        false,
                    ),
                    (crypto::certificate_fingerprint(&b), trust(&b), true),
                ] {
                    let connector =
                        TlsConnector::from(tls::client(&a, client_trust, expected).unwrap());
                    let (client, server) = tokio::join!(
                        async {
                            connector
                                .connect(
                                    rustls::pki_types::ServerName::IpAddress(addr.ip().into()),
                                    TcpStream::connect(addr).await.unwrap(),
                                )
                                .await
                        },
                        async { acceptor.accept(listener.accept().await.unwrap().0).await }
                    );
                    if !valid {
                        assert!(client.is_err());
                        assert!(server.is_err());
                        continue;
                    }
                    let (a_channels, mut a_rx) = channels();
                    let (b_channels, mut b_rx) = channels();
                    let cancel = CancellationToken::new();
                    let a_res = reserve(
                        &Default::default(),
                        &cancel,
                        &crypto::certificate_fingerprint(&a),
                        crypto::certificate_fingerprint(&b),
                        true,
                    )
                    .unwrap();
                    let b_res = reserve(
                        &Default::default(),
                        &cancel,
                        &crypto::certificate_fingerprint(&b),
                        crypto::certificate_fingerprint(&a),
                        false,
                    )
                    .unwrap();
                    let a_task =
                        spawn_local(session(client.unwrap().into(), a_res, a_channels.clone()));
                    let b_task =
                        spawn_local(session(server.unwrap().into(), b_res, b_channels.clone()));
                    timeout(Duration::from_secs(2), async {
                        while a_channels.connected.load(Ordering::Acquire) == 0
                            || b_channels.connected.load(Ordering::Acquire) == 0
                        {
                            tokio::task::yield_now().await;
                        }
                    })
                    .await
                    .unwrap();
                    a_channels
                        .local
                        .send_replace(Some(Arc::new(Content::Text("한영 clipboard".into()))));
                    assert_eq!(
                        timeout(Duration::from_secs(2), b_rx.recv())
                            .await
                            .unwrap()
                            .unwrap()
                            .0,
                        Content::Text("한영 clipboard".into())
                    );
                    b_channels.local.send_replace(Some(Arc::new(Content::Image {
                        width: 1,
                        height: 1,
                        rgba: vec![1, 2, 3, 4],
                    })));
                    assert_eq!(
                        timeout(Duration::from_secs(2), a_rx.recv())
                            .await
                            .unwrap()
                            .unwrap()
                            .0,
                        Content::Image {
                            width: 1,
                            height: 1,
                            rgba: vec![1, 2, 3, 4]
                        }
                    );
                    cancel.cancel();
                    let _ = a_task.await;
                    let _ = b_task.await;
                }
            })
            .await;
    }
}
