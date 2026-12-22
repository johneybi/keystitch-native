use crate::client::ClientManager;
use crate::{config::local_commit, crypto};
use lan_mouse_ipc::ClientHandle;
use lan_mouse_proto::{MAX_EVENT_SIZE, ProtoEvent};
use local_channel::mpsc::{Receiver, Sender, channel};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    io,
    net::{IpAddr, SocketAddr},
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use thiserror::Error;
use tokio::{
    net::UdpSocket,
    task::{JoinSet, spawn_local},
};
use tokio_util::sync::CancellationToken;
use webrtc_dtls::{
    config::{Config, ExtendedMasterSecretType},
    conn::DTLSConn,
    crypto::Certificate,
};
use webrtc_util::Conn;

#[derive(Debug, Error)]
pub(crate) enum LanMouseConnectionError {
    #[error(transparent)]
    Bind(#[from] io::Error),
    #[error(transparent)]
    Dtls(#[from] webrtc_dtls::Error),
    #[error(transparent)]
    Webrtc(#[from] webrtc_util::Error),
    #[error("not connected")]
    NotConnected,
    #[error("emulation is disabled on the target device")]
    TargetEmulationDisabled,
    #[error("Connection timed out")]
    Timeout,
}

const DEFAULT_CONNECTION_TIMEOUT: Duration = Duration::from_secs(5);

async fn connect(
    addr: SocketAddr,
    cert: Certificate,
    fingerprint: Option<String>,
) -> Result<(Arc<dyn Conn + Sync + Send>, SocketAddr), (SocketAddr, LanMouseConnectionError)> {
    log::info!("connecting to {addr} ...");
    let conn = Arc::new(
        UdpSocket::bind("0.0.0.0:0")
            .await
            .map_err(|e| (addr, e.into()))?,
    );
    conn.connect(addr).await.map_err(|e| (addr, e.into()))?;
    let config = Config {
        certificates: vec![cert],
        server_name: "ignored".to_owned(),
        insecure_skip_verify: true, // self-signed device certificates are verified by fingerprint below
        verify_peer_certificate: fingerprint.map(|expected| {
            let verifier: Arc<
                dyn Fn(
                        &[Vec<u8>],
                        &[rustls::pki_types::CertificateDer<'static>],
                    ) -> Result<(), webrtc_dtls::Error>
                    + Send
                    + Sync,
            > = Arc::new(move |certificates, _| {
                if certificates.first().is_some_and(|cert| {
                    crypto::generate_fingerprint(cert).eq_ignore_ascii_case(&expected)
                }) {
                    Ok(())
                } else {
                    Err(webrtc_dtls::Error::ErrVerifyDataMismatch)
                }
            });
            verifier
        }),
        extended_master_secret: ExtendedMasterSecretType::Require,
        ..Default::default()
    };
    let timeout = tokio::time::sleep(DEFAULT_CONNECTION_TIMEOUT);
    tokio::select! {
        _ = timeout => Err((addr, LanMouseConnectionError::Timeout)),
        result = DTLSConn::new(conn, config, true, None) => match result {
            Ok(dtls_conn) => Ok((Arc::new(dtls_conn), addr)),
            Err(e) => Err((addr, e.into())),
        }
    }
}

async fn connect_any(
    addrs: &[SocketAddr],
    cert: Certificate,
    fingerprint: Option<String>,
) -> Result<(Arc<dyn Conn + Send + Sync>, SocketAddr), LanMouseConnectionError> {
    let mut joinset = JoinSet::new();
    for &addr in addrs {
        joinset.spawn_local(connect(addr, cert.clone(), fingerprint.clone()));
    }
    loop {
        match joinset.join_next().await {
            None => return Err(LanMouseConnectionError::NotConnected),
            Some(r) => match r.expect("join error") {
                Ok(conn) => return Ok(conn),
                Err((a, e)) => {
                    log::warn!("failed to connect to {a}: `{e}`")
                }
            },
        };
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PeerTarget {
    ips: HashSet<IpAddr>,
    port: u16,
    fingerprint: Option<String>,
}

fn active_target(manager: &ClientManager, handle: ClientHandle) -> Option<PeerTarget> {
    let (config, state) = manager.get_state(handle)?;
    (state.active && !state.ips.is_empty()).then_some(PeerTarget {
        ips: state.ips,
        port: config.port,
        fingerprint: config.peer_fingerprint,
    })
}

type Connection = Arc<dyn Conn + Send + Sync>;
type Peers = Rc<RefCell<HashMap<ClientHandle, Peer>>>;

struct Peer {
    target: PeerTarget,
    lifetime: Rc<CancellationToken>,
    connection: Option<(SocketAddr, Connection)>,
}

pub(crate) struct LanMouseConnection {
    cert: Certificate,
    client_manager: ClientManager,
    peers: Peers,
    recv_rx: Receiver<(ClientHandle, ProtoEvent)>,
    recv_tx: Sender<(ClientHandle, ProtoEvent)>,
}

impl LanMouseConnection {
    pub(crate) fn new(cert: Certificate, client_manager: ClientManager) -> Self {
        let (recv_tx, recv_rx) = channel();
        Self {
            cert,
            client_manager,
            peers: Default::default(),
            recv_rx,
            recv_tx,
        }
    }

    pub(crate) fn is_alive(&self, handle: ClientHandle) -> bool {
        self.peers
            .borrow()
            .get(&handle)
            .is_some_and(|peer| peer.connection.is_some())
            && self.client_manager.alive(handle)
    }

    pub(crate) async fn recv(&mut self) -> (ClientHandle, ProtoEvent) {
        self.recv_rx.recv().await.expect("channel closed")
    }

    /// Prepare configured peers before the cursor reaches their screen edge.
    /// A connection has one lifetime token; obsolete tasks can never publish
    /// status for a later client even when the numeric handle is reused.
    pub(crate) fn prepare(&self, handle: ClientHandle) {
        let Some(target) = active_target(&self.client_manager, handle) else {
            return;
        };
        if self
            .peers
            .borrow()
            .get(&handle)
            .is_some_and(|peer| peer.target == target)
        {
            return;
        }
        self.forget(handle);
        let lifetime = Rc::new(CancellationToken::new());
        self.peers.borrow_mut().insert(
            handle,
            Peer {
                target: target.clone(),
                lifetime: lifetime.clone(),
                connection: None,
            },
        );
        spawn_local(run_peer(
            self.client_manager.clone(),
            self.cert.clone(),
            handle,
            target,
            self.peers.clone(),
            lifetime,
            self.recv_tx.clone(),
        ));
    }

    pub(crate) fn forget(&self, handle: ClientHandle) {
        if let Some(peer) = self.peers.borrow_mut().remove(&handle) {
            peer.lifetime.cancel();
        }
        clear_peer_status(&self.client_manager, handle);
    }

    pub(crate) async fn send(
        &self,
        event: ProtoEvent,
        handle: ClientHandle,
    ) -> Result<(), LanMouseConnectionError> {
        self.prepare(handle);
        let peer = self.peers.borrow().get(&handle).and_then(|peer| {
            peer.connection
                .clone()
                .map(|(addr, conn)| (addr, conn, peer.lifetime.clone()))
        });
        let Some((addr, conn, lifetime)) = peer else {
            return Err(LanMouseConnectionError::NotConnected);
        };
        if !self.client_manager.alive(handle) {
            return Err(LanMouseConnectionError::TargetEmulationDisabled);
        }
        if let Err(error) = send_event(&conn, event).await {
            log::warn!("client {handle} failed to send: {error}");
            if current_peer(&self.peers, handle, &lifetime) {
                self.forget(handle);
            }
            return Err(error);
        }
        log::trace!("{event} >->->->->- {addr}");
        Ok(())
    }
}

impl Drop for LanMouseConnection {
    fn drop(&mut self) {
        for peer in self.peers.borrow_mut().drain().map(|(_, peer)| peer) {
            peer.lifetime.cancel();
        }
    }
}

fn current_peer(peers: &Peers, handle: ClientHandle, lifetime: &Rc<CancellationToken>) -> bool {
    peers
        .borrow()
        .get(&handle)
        .is_some_and(|peer| Rc::ptr_eq(&peer.lifetime, lifetime))
}

fn clear_peer_status(manager: &ClientManager, handle: ClientHandle) {
    manager.set_active_addr(handle, None);
    manager.set_alive(handle, false);
    manager.set_peer_commit(handle, None);
}

async fn send_event(conn: &Connection, event: ProtoEvent) -> Result<(), LanMouseConnectionError> {
    let (buf, len): ([u8; MAX_EVENT_SIZE], usize) = event.into();
    tokio::time::timeout(Duration::from_millis(500), conn.send(&buf[..len]))
        .await
        .map_err(|_| LanMouseConnectionError::Timeout)??;
    Ok(())
}

async fn run_peer(
    manager: ClientManager,
    cert: Certificate,
    handle: ClientHandle,
    target: PeerTarget,
    peers: Peers,
    lifetime: Rc<CancellationToken>,
    tx: Sender<(ClientHandle, ProtoEvent)>,
) {
    log::info!("connecting to client {handle}");
    let addresses: Vec<_> = target
        .ips
        .iter()
        .map(|&ip| SocketAddr::new(ip, target.port))
        .collect();
    let result = tokio::select! {
        _ = lifetime.cancelled() => return,
        result = connect_any(&addresses, cert, target.fingerprint.clone()) => result,
    };
    let (conn, addr) = match result {
        Ok(pair) => pair,
        Err(_) => {
            if current_peer(&peers, handle, &lifetime) {
                peers.borrow_mut().remove(&handle);
                clear_peer_status(&manager, handle);
            }
            return;
        }
    };
    if !current_peer(&peers, handle, &lifetime)
        || active_target(&manager, handle).as_ref() != Some(&target)
    {
        let _ = conn.close().await;
        if current_peer(&peers, handle, &lifetime) {
            peers.borrow_mut().remove(&handle);
            clear_peer_status(&manager, handle);
        }
        return;
    }
    peers
        .borrow_mut()
        .get_mut(&handle)
        .expect("current peer")
        .connection = Some((addr, conn.clone()));
    manager.set_active_addr(handle, Some(addr));
    log::info!("client {handle} connected @ {addr}");
    // Hello is advisory and may be ignored by a legacy peer.
    let _ = send_event(
        &conn,
        ProtoEvent::Hello {
            commit: local_commit(),
        },
    )
    .await;
    let mut last_pong = Instant::now();
    let mut ping = tokio::time::interval(Duration::from_millis(500));
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buf = [0u8; MAX_EVENT_SIZE];
    loop {
        tokio::select! {
            _ = lifetime.cancelled() => break,
            _ = ping.tick() => {
                if last_pong.elapsed() > Duration::from_secs(2) || send_event(&conn, ProtoEvent::Ping).await.is_err() { break; }
            },
            result = conn.recv(&mut buf) => {
                let Ok(len) = result else { break; };
                if !current_peer(&peers, handle, &lifetime) { break; }
                match ProtoEvent::decode_datagram(&buf[..len]) {
                    Ok(ProtoEvent::Pong(alive)) => { last_pong = Instant::now(); manager.set_alive(handle, alive); }
                    Ok(ProtoEvent::Hello { commit }) => manager.set_peer_commit(handle, Some(commit)),
                    Ok(event) => { log::trace!("{addr} <==<==<== {event}"); let _ = tx.send((handle,event)); }
                    Err(e) => log::debug!("ignoring undecodable event from {addr}: {e}"),
                }
            }
        }
    }
    if current_peer(&peers, handle, &lifetime) {
        peers.borrow_mut().remove(&handle);
        clear_peer_status(&manager, handle);
    }
    let _ = conn.close().await;
    log::info!("client {handle} @ {addr} connection closed");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::ConfigClient,
        crypto,
        emulation::{Emulation, EmulationEvent},
        listen::LanMouseListener,
    };
    use lan_mouse_ipc::Position;
    use std::sync::{Mutex, RwLock};

    async fn wait_until(mut predicate: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(4), async {
            while !predicate() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("connection state timed out");
    }

    #[tokio::test]
    #[ignore = "uses authenticated loopback UDP endpoints"]
    async fn preconnect_and_restore_after_peer_restart() {
        tokio::task::LocalSet::new().run_until(async {
            let local = Certificate::generate_self_signed(["test".to_owned()]).unwrap();
            let remote = Certificate::generate_self_signed(["test".to_owned()]).unwrap();
            let authorized = Arc::new(RwLock::new(HashMap::from([(crypto::certificate_fingerprint(&local), "test".to_owned())])));
            let port = std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
            let start = || async { LanMouseListener::new(port, remote.clone(), authorized.clone()).await.unwrap() };
            let manager = ClientManager::default();
            let handle = manager.add_with_config(ConfigClient { ips: HashSet::from(["127.0.0.1".parse().unwrap()]), hostname: None, peer_fingerprint: Some(crypto::certificate_fingerprint(&remote)), port, pos: Position::Right, active: true, enter_hook: None, leave_hook: None });
            let mut connector = LanMouseConnection::new(local, manager);
            for serial in [1, 2] {
                let mut emulation = Emulation::new(Some(input_emulation::Backend::Dummy), start().await, Default::default(), Arc::new(Mutex::new(None)), None);
                assert!(matches!(emulation.event().await, EmulationEvent::EmulationEnabled));
                connector.prepare(handle);
                wait_until(|| connector.is_alive(handle)).await;
                connector.send(ProtoEvent::EnterSession(lan_mouse_proto::Position::Left, serial), handle).await.unwrap();
                assert!(matches!(tokio::time::timeout(Duration::from_secs(2), connector.recv()).await.unwrap(), (h, ProtoEvent::Ack(s)) if h == handle && s == serial));
                emulation.terminate().await;
                wait_until(|| !connector.is_alive(handle)).await;
            }
        }).await;
    }
}
