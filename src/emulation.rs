use crate::listen::{LanMouseListener, ListenEvent, ListenerCreationError};
use crate::mouse_mapping::{InputMappings, MouseMapper};
use crate::{
    config::local_commit,
    handoff::{EnterAction, IncomingHandoff},
};
use futures::StreamExt;
use input_emulation::{EmulationHandle, InputEmulation, InputEmulationError, WindowIdentifier};
use input_event::{Event, PointerEvent};
use lan_mouse_proto::{Position, ProtoEvent};
use local_channel::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::{
    cell::Cell,
    collections::HashMap,
    net::SocketAddr,
    rc::Rc,
    time::{Duration, Instant},
};
use tokio::{
    select,
    task::{JoinHandle, spawn_local},
};
use tokio_util::sync::CancellationToken;

/// emulation handling events received from a listener
pub(crate) struct Emulation {
    task: JoinHandle<()>,
    request_tx: Sender<EmulationRequest>,
    event_rx: Receiver<EmulationEvent>,
}

pub(crate) enum EmulationEvent {
    Connected {
        addr: SocketAddr,
        fingerprint: String,
    },
    ConnectionAttempt {
        fingerprint: String,
    },
    /// new connection
    Entered {
        /// address of the connection
        addr: SocketAddr,
        /// position of the connection
        pos: lan_mouse_ipc::Position,
        /// certificate fingerprint of the connection
        fingerprint: String,
    },
    /// connection closed
    Disconnected {
        addr: SocketAddr,
    },
    /// the port of the listener has changed
    PortChanged(Result<u16, ListenerCreationError>),
    /// emulation was disabled
    EmulationDisabled,
    /// emulation was enabled
    EmulationEnabled,
    /// capture should be released
    ReleaseNotify,
    /// peer sent us a Hello with its build commit hash. Used to
    /// populate `client_manager.peer_commit` from the listen side
    /// too — without this, peer-version visibility silently fails
    /// whenever the outgoing connection in the *other* direction is
    /// broken (one-way setups, asymmetric NAT, peer's TCP listener
    /// down). The connect-side path stays as the primary source;
    /// this is the defensive fallback.
    PeerHello {
        addr: SocketAddr,
        commit: [u8; 8],
    },
}

enum EmulationRequest {
    Reenable,
    Release(SocketAddr),
    ChangePort(u16),
    SetInputMapping(InputMappings),
    Terminate,
}

impl Emulation {
    pub(crate) fn new(
        backend: Option<input_emulation::Backend>,
        listener: LanMouseListener,
        input_mapping: InputMappings,
        window_id: Arc<Mutex<Option<WindowIdentifier>>>,
        notify_startup: Option<CancellationToken>,
    ) -> Self {
        let emulation_proxy =
            EmulationProxy::new(backend, input_mapping, window_id, notify_startup);
        let (request_tx, request_rx) = channel();
        let (event_tx, event_rx) = channel();
        let emulation_task = ListenTask {
            listener,
            emulation_proxy,
            request_rx,
            event_tx,
        };
        let task = spawn_local(emulation_task.run());
        Self {
            task,
            request_tx,
            event_rx,
        }
    }

    pub(crate) fn send_leave_event(&self, addr: SocketAddr) {
        self.request_tx
            .send(EmulationRequest::Release(addr))
            .expect("channel closed");
    }

    pub(crate) fn reenable(&self) {
        self.request_tx
            .send(EmulationRequest::Reenable)
            .expect("channel closed");
    }

    pub(crate) fn set_input_mapping(&self, mapping: InputMappings) {
        self.request_tx
            .send(EmulationRequest::SetInputMapping(mapping))
            .expect("channel closed");
    }

    pub(crate) fn request_port_change(&self, port: u16) {
        self.request_tx
            .send(EmulationRequest::ChangePort(port))
            .expect("channel closed")
    }

    pub(crate) async fn event(&mut self) -> EmulationEvent {
        self.event_rx.recv().await.expect("channel closed")
    }

    /// wait for termination
    pub(crate) async fn terminate(&mut self) {
        log::debug!("terminating emulation");
        self.request_tx
            .send(EmulationRequest::Terminate)
            .expect("channel closed");
        if let Err(e) = (&mut self.task).await {
            log::warn!("{e}");
        }
    }
}

struct ListenTask {
    listener: LanMouseListener,
    emulation_proxy: EmulationProxy,
    request_rx: Receiver<EmulationRequest>,
    event_tx: Sender<EmulationEvent>,
}

impl ListenTask {
    async fn run(mut self) {
        let mut interval = tokio::time::interval(Duration::from_millis(500));
        let mut handoffs: HashMap<SocketAddr, IncomingHandoff> = HashMap::new();
        let mut authenticated: HashMap<SocketAddr, String> = HashMap::new();
        let mut last_response = HashMap::new();
        let mut rejected_connections = HashMap::new();
        loop {
            select! {
                e = self.listener.next() => {match e {
                    Some(ListenEvent::Msg { event, addr }) => {
                        if !authenticated.get(&addr).is_some_and(|fp| self.listener.is_authorized(fp)) { continue; }
                        log::trace!("{event} <-<-<-<-<- {addr}");
                        last_response.insert(addr, Instant::now());
                        match event {
                            ProtoEvent::Enter(pos) | ProtoEvent::EnterSession(pos, _) => {
                                let serial = match event { ProtoEvent::EnterSession(_, serial) => serial, _ => 0 };
                                if !self.emulation_proxy.emulation_active.get() { continue; }
                                if let Some(fingerprint) = self.listener.get_certificate_fingerprint(addr).await {
                                    use std::collections::hash_map::Entry;
                                    let action = match handoffs.entry(addr) {
                                        Entry::Vacant(e) => { e.insert(IncomingHandoff::new(serial)); EnterAction::Start }
                                        Entry::Occupied(mut e) => e.get_mut().enter(serial),
                                    };
                                    match action {
                                        EnterAction::Start => {
                                            self.emulation_proxy.remove(addr);
                                            log::info!("releasing capture: {addr} entered this device (session {serial})");
                                            self.event_tx.send(EmulationEvent::ReleaseNotify).expect("channel closed");
                                            self.event_tx.send(EmulationEvent::Entered{addr, pos: to_ipc_pos(pos), fingerprint}).expect("channel closed");
                                            self.listener.reply(addr, ProtoEvent::Ack(serial)).await;
                                        }
                                        EnterAction::Ack => self.listener.reply(addr, ProtoEvent::Ack(serial)).await,
                                        EnterAction::Return => {
                                            if let Some(serial) = handoffs.get_mut(&addr).and_then(|h| h.return_notice(Instant::now())) {
                                                self.listener.reply(addr, ProtoEvent::Leave(serial)).await;
                                            }
                                        }
                                        EnterAction::Ignore => {}
                                    }
                                }
                            }
                            ProtoEvent::Leave(serial) => {
                                if handoffs.entry(addr).or_insert_with(|| IncomingHandoff::new(serial)).close(serial) {
                                    self.emulation_proxy.remove(addr);
                                }
                                self.listener.reply(addr, ProtoEvent::Ack(serial)).await;
                            }
                            ProtoEvent::Input(input) | ProtoEvent::InputSession(input, _) => {
                                let serial = match event { ProtoEvent::InputSession(_, serial) => serial, _ => 0 };
                                if let Some(handoff) = handoffs.get_mut(&addr) {
                                    if handoff.accepts_input(serial) {
                                        self.emulation_proxy.consume(input, addr);
                                    } else if let Some(serial) = handoff.return_notice(Instant::now()) {
                                        self.listener.reply(addr, ProtoEvent::Leave(serial)).await;
                                    }
                                }
                            }
                            ProtoEvent::Ping => {
                                self.listener.reply(addr, ProtoEvent::Pong(self.emulation_proxy.emulation_active.get())).await;
                                if let Some(serial) = handoffs.get_mut(&addr).and_then(|h| h.return_notice(Instant::now())) {
                                    self.listener.reply(addr, ProtoEvent::Leave(serial)).await;
                                }
                            }
                            // Peer's version handshake. Echo our own
                            // commit back so the peer's connect-side
                            // receive_loop populates its `peer_commit`,
                            // AND publish a PeerHello upward so our
                            // service can populate ours from the listen
                            // side too — the connect side is the primary
                            // path, but if the outbound direction is
                            // broken (one-way setup, NAT, peer's TCP
                            // listener down) the version display would
                            // otherwise silently say "unknown" while
                            // the peer is in fact happily talking to us.
                            ProtoEvent::Hello { commit } => {
                                self.listener.reply(addr, ProtoEvent::Hello { commit: local_commit() }).await;
                                self.event_tx.send(EmulationEvent::PeerHello { addr, commit }).expect("channel closed");
                            }
                            _ => {}
                        }
                    }
                    Some(ListenEvent::Accept { addr, fingerprint }) => {
                        authenticated.insert(addr, fingerprint.clone());
                        handoffs.remove(&addr);
                        self.emulation_proxy.remove(addr);
                        self.event_tx.send(EmulationEvent::Connected { addr, fingerprint }).expect("channel closed");
                    }
                    Some(ListenEvent::Closed { addr }) => {
                        if authenticated.remove(&addr).is_some() {
                            last_response.remove(&addr);
                            handoffs.remove(&addr);
                            self.emulation_proxy.remove(addr);
                            self.event_tx.send(EmulationEvent::Disconnected { addr }).expect("channel closed");
                        }
                    }
                    Some(ListenEvent::Rejected { fingerprint }) => {
                        if rejected_connections.insert(fingerprint.clone(), Instant::now())
                            .is_none_or(|i| i.elapsed() >= Duration::from_secs(2)) {
                                self.event_tx.send(EmulationEvent::ConnectionAttempt { fingerprint }).expect("channel closed");
                            }
                    }
                    None => break
                }}
                event = self.emulation_proxy.event() => {
                    // Return active control immediately if the receiving backend
                    // fails. Any queued input belongs to those closed visits.
                    if matches!(event, EmulationEvent::EmulationDisabled) {
                        for (&addr, handoff) in &mut handoffs {
                            if handoff.begin_return() {
                                if let Some(serial) = handoff.return_notice(Instant::now()) {
                                    self.listener.reply(addr, ProtoEvent::Leave(serial)).await;
                                }
                            }
                        }
                    }
                    self.event_tx.send(event).expect("channel closed");
                }
                request = self.request_rx.recv() => match request.expect("channel closed") {
                    // reenable emulation
                    EmulationRequest::Reenable => self.emulation_proxy.reenable(),
                    EmulationRequest::SetInputMapping(mapping) => self.emulation_proxy.set_input_mapping(mapping),
                    // notify the other end that we hit a barrier (should release capture)
                    EmulationRequest::Release(addr) => {
                        if let Some(handoff) = handoffs.get_mut(&addr) {
                            if handoff.begin_return() {
                                self.emulation_proxy.remove(addr);
                            }
                            if let Some(serial) = handoff.return_notice(Instant::now()) {
                                self.listener.reply(addr, ProtoEvent::Leave(serial)).await;
                            }
                        }
                    },
                    EmulationRequest::ChangePort(port) => {
                        self.listener.request_port_change(port);
                        let result = self.listener.port_changed().await;
                        self.event_tx.send(EmulationEvent::PortChanged(result)).expect("channel closed");
                    }
                    EmulationRequest::Terminate => break,
                },
                _ = interval.tick() => {
                    let revoked: Vec<_> = authenticated.iter().filter_map(|(&addr, fp)| (!self.listener.is_authorized(fp)).then_some(addr)).collect();
                    for addr in revoked {
                        authenticated.remove(&addr);
                        handoffs.remove(&addr);
                        last_response.remove(&addr);
                        self.emulation_proxy.remove(addr);
                        self.listener.disconnect(addr).await;
                        self.event_tx.send(EmulationEvent::Disconnected { addr }).expect("channel closed");
                    }
                    last_response.retain(|&addr,instant| {
                        if instant.elapsed() > Duration::from_secs(2) {
                            log::warn!("releasing keys: {addr} not responding!");
                            self.emulation_proxy.remove(addr);
                            handoffs.remove(&addr);
                            self.event_tx.send(EmulationEvent::Disconnected { addr }).expect("channel closed");
                            false
                        } else {
                            true
                        }
                    });
                }
            }
        }
        self.listener.terminate().await;
        self.emulation_proxy.terminate().await;
    }
}

/// proxy handling the actual input emulation,
/// discarding events when it is disabled
pub(crate) struct EmulationProxy {
    emulation_active: Rc<Cell<bool>>,
    exit_requested: Rc<Cell<bool>>,
    request_tx: Sender<ProxyRequest>,
    event_rx: Receiver<EmulationEvent>,
    task: JoinHandle<()>,
}

enum ProxyRequest {
    Input(Event, SocketAddr),
    Remove(SocketAddr),
    SetInputMapping(InputMappings),
    Terminate,
    Reenable,
}

impl EmulationProxy {
    fn new(
        backend: Option<input_emulation::Backend>,
        input_mapping: InputMappings,
        window_id: Arc<Mutex<Option<WindowIdentifier>>>,
        notify_startup: Option<CancellationToken>,
    ) -> Self {
        let (request_tx, request_rx) = channel();
        let (event_tx, event_rx) = channel();
        let emulation_active = Rc::new(Cell::new(false));
        let exit_requested = Rc::new(Cell::new(false));
        let emulation_task = EmulationTask {
            backend,
            exit_requested: exit_requested.clone(),
            request_rx,
            event_tx,
            handles: Default::default(),
            input_mapping,
            mouse_states: Default::default(),
            next_id: 0,
            window_id,
            notify_startup,
        };
        let task = spawn_local(emulation_task.run());
        Self {
            emulation_active,
            exit_requested,
            request_tx,
            task,
            event_rx,
        }
    }

    async fn event(&mut self) -> EmulationEvent {
        let event = self.event_rx.recv().await.expect("channel closed");
        if let EmulationEvent::EmulationEnabled = event {
            self.emulation_active.replace(true);
        }
        if let EmulationEvent::EmulationDisabled = event {
            self.emulation_active.replace(false);
        }
        event
    }

    fn consume(&self, event: Event, addr: SocketAddr) {
        // ignore events if emulation is currently disabled
        if self.emulation_active.get() {
            self.request_tx
                .send(ProxyRequest::Input(event, addr))
                .expect("channel closed");
        }
    }

    fn set_input_mapping(&self, mapping: InputMappings) {
        self.request_tx
            .send(ProxyRequest::SetInputMapping(mapping))
            .expect("channel closed");
    }

    fn remove(&self, addr: SocketAddr) {
        self.request_tx
            .send(ProxyRequest::Remove(addr))
            .expect("channel closed");
    }

    fn reenable(&self) {
        self.request_tx
            .send(ProxyRequest::Reenable)
            .expect("channel closed");
    }

    async fn terminate(&mut self) {
        self.exit_requested.replace(true);
        self.request_tx
            .send(ProxyRequest::Terminate)
            .expect("channel closed");
        let _ = (&mut self.task).await;
    }
}

struct EmulationTask {
    backend: Option<input_emulation::Backend>,
    exit_requested: Rc<Cell<bool>>,
    request_rx: Receiver<ProxyRequest>,
    event_tx: Sender<EmulationEvent>,
    handles: HashMap<SocketAddr, EmulationHandle>,
    input_mapping: InputMappings,
    mouse_states: HashMap<EmulationHandle, MouseMapper>,
    next_id: EmulationHandle,
    window_id: Arc<Mutex<Option<input_emulation::WindowIdentifier>>>,
    notify_startup: Option<CancellationToken>,
}

impl EmulationTask {
    async fn run(mut self) {
        if let Some(startup) = self.notify_startup.clone() {
            tokio::select! {
                _ = startup.cancelled() => {}
                // emulation is not active yet -> other requests are ignored
                _ = wait_for_termination(&mut self.request_rx, &mut self.input_mapping) => return,
            }
        }
        let mut retry_delay = Duration::from_secs(1);
        loop {
            let started = Instant::now();
            if let Err(e) = self.do_emulation().await {
                log::warn!("input emulation exited: {e}");
            }
            if self.exit_requested.get() {
                break;
            }
            if started.elapsed() > Duration::from_secs(30) {
                retry_delay = Duration::from_secs(1);
            }
            // The native backends use silent permission/readiness checks. Avoid
            // generating portal prompts on other platforms without user action.
            let retry = cfg!(any(windows, target_os = "macos"));
            let deadline = tokio::time::Instant::now() + retry_delay;
            retry_delay = (retry_delay * 2).min(Duration::from_secs(15));
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(deadline), if retry => break,
                    request = self.request_rx.recv() => match request.expect("channel closed") {
                        ProxyRequest::Reenable => { retry_delay = Duration::from_secs(1); break; },
                        ProxyRequest::Terminate => return,
                        ProxyRequest::Input(..) | ProxyRequest::Remove(..) => {},
                        ProxyRequest::SetInputMapping(mapping) => self.input_mapping = mapping,
                    }
                }
            }
        }
    }

    async fn do_emulation(&mut self) -> Result<(), InputEmulationError> {
        log::info!("creating input emulation ...");
        let mut emulation = tokio::select! {
            r = InputEmulation::new(self.backend, self.window_id.clone()) => r?,
            // allow termination event while requesting input emulation
            _ = wait_for_termination(&mut self.request_rx, &mut self.input_mapping) => return Ok(()),
        };

        // used to send enabled and disabled events
        let _emulation_guard = DropGuard::new(
            self.event_tx.clone(),
            EmulationEvent::EmulationEnabled,
            EmulationEvent::EmulationDisabled,
        );

        // create active handles
        if let Err(e) = self.create_clients(&mut emulation).await {
            emulation.terminate().await;
            return Err(e);
        }

        let res = self.do_emulation_session(&mut emulation).await;
        // FIXME replace with async drop when stabilized
        emulation.terminate().await;
        self.handles.clear();
        self.mouse_states.clear();
        res
    }

    async fn create_clients(
        &mut self,
        emulation: &mut InputEmulation,
    ) -> Result<(), InputEmulationError> {
        for handle in self.handles.values() {
            tokio::select! {
                _ = emulation.create(*handle) => {},
                _ = wait_for_termination(&mut self.request_rx, &mut self.input_mapping) => return Ok(()),
            }
        }
        Ok(())
    }

    async fn do_emulation_session(
        &mut self,
        emulation: &mut InputEmulation,
    ) -> Result<(), InputEmulationError> {
        let mut health = tokio::time::interval(Duration::from_secs(1));
        health.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = health.tick() => emulation.health_check().await?,
                e = self.request_rx.recv() => match e.expect("channel closed") {
                    ProxyRequest::Input(event, addr) => {
                        let handle = match self.handles.get(&addr) {
                            Some(&handle) => handle,
                            None => {
                                let handle = self.next_id;
                                self.next_id += 1;
                                emulation.create(handle).await;
                                self.handles.insert(addr, handle);
                                handle
                            }
                        };
                        match event {
                            Event::Pointer(PointerEvent::Button { .. }) | Event::Keyboard(_) => {
                                let events = self.mouse_states.entry(handle).or_default().consume(event, &self.input_mapping.mouse, &self.input_mapping.keyboard);
                                for event in events { emulation.consume(event, handle).await?; }
                            }
                            _ => emulation.consume(event, handle).await?,
                        }
                    },
                    ProxyRequest::Remove(addr) => {
                        if let Some(handle) = self.handles.remove(&addr) {
                            self.mouse_states.remove(&handle);
                            emulation.destroy(handle).await;
                        }
                    }
                    ProxyRequest::SetInputMapping(mapping) => self.input_mapping = mapping,
                    ProxyRequest::Terminate => break Ok(()),
                    ProxyRequest::Reenable => continue,
                },
            }
        }
    }
}

fn to_ipc_pos(pos: Position) -> lan_mouse_ipc::Position {
    match pos {
        Position::Left => lan_mouse_ipc::Position::Left,
        Position::Right => lan_mouse_ipc::Position::Right,
        Position::Top => lan_mouse_ipc::Position::Top,
        Position::Bottom => lan_mouse_ipc::Position::Bottom,
    }
}

async fn wait_for_termination(rx: &mut Receiver<ProxyRequest>, input_mapping: &mut InputMappings) {
    loop {
        match rx.recv().await.expect("channel closed") {
            ProxyRequest::Terminate => return,
            ProxyRequest::Input(_, _) => continue,
            ProxyRequest::Remove(_) => continue,
            ProxyRequest::SetInputMapping(mapping) => *input_mapping = mapping,
            ProxyRequest::Reenable => continue,
        }
    }
}

struct DropGuard<T> {
    tx: Sender<T>,
    on_drop: Option<T>,
}

impl<T> DropGuard<T> {
    fn new(tx: Sender<T>, on_new: T, on_drop: T) -> Self {
        tx.send(on_new).expect("channel closed");
        let on_drop = Some(on_drop);
        Self { tx, on_drop }
    }
}

impl<T> Drop for DropGuard<T> {
    fn drop(&mut self) {
        self.tx
            .send(self.on_drop.take().expect("item"))
            .expect("channel closed");
    }
}

#[cfg(test)]
mod handoff_transport_tests {
    use super::*;
    use crate::crypto;
    use std::sync::RwLock;
    use tokio::net::UdpSocket;
    use webrtc_dtls::{
        config::{Config, ExtendedMasterSecretType},
        conn::DTLSConn,
        crypto::Certificate,
    };
    use webrtc_util::Conn;

    async fn send(conn: &DTLSConn, event: ProtoEvent) {
        let (buf, len) = event.into();
        conn.send(&buf[..len]).await.unwrap();
    }
    async fn receive(conn: &DTLSConn) -> ProtoEvent {
        let mut buf = [0; lan_mouse_proto::MAX_EVENT_SIZE];
        let len = conn.recv(&mut buf).await.unwrap();
        ProtoEvent::decode_datagram(&buf[..len]).unwrap()
    }
    async fn next_entry(emulation: &mut Emulation) -> SocketAddr {
        let mut released = false;
        loop {
            match emulation.event().await {
                EmulationEvent::ReleaseNotify => {
                    assert!(!released);
                    released = true;
                }
                EmulationEvent::Entered { addr, .. } => {
                    assert!(released);
                    return addr;
                }
                _ => {}
            }
        }
    }

    #[tokio::test]
    #[ignore = "binds a temporary UDP socket and exercises two authenticated loopback peers"]
    async fn production_listener_acknowledges_retries_and_isolates_handoffs() {
        tokio::task::LocalSet::new()
            .run_until(async {
                tokio::time::timeout(Duration::from_secs(15), async {
                    let server = Certificate::generate_self_signed(["test".to_owned()]).unwrap();
                    let client = Certificate::generate_self_signed(["test".to_owned()]).unwrap();
                    let peer_fingerprint = crypto::certificate_fingerprint(&server);
                    let auth = HashMap::from([(
                        crypto::certificate_fingerprint(&client),
                        "test".to_owned(),
                    )]);
                    let port = std::net::UdpSocket::bind("127.0.0.1:0")
                        .unwrap()
                        .local_addr()
                        .unwrap()
                        .port();
                    let listener = LanMouseListener::new(port, server, Arc::new(RwLock::new(auth)))
                        .await
                        .unwrap();
                    let mut emulation = Emulation::new(
                        Some(input_emulation::Backend::Dummy),
                        listener,
                        InputMappings::default(),
                        Arc::new(Mutex::new(None)),
                        None,
                    );
                    assert!(matches!(
                        emulation.event().await,
                        EmulationEvent::EmulationEnabled
                    ));
                    let udp = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
                    udp.connect(("127.0.0.1", port)).await.unwrap();
                    let conn = DTLSConn::new(
                        udp,
                        Config {
                            certificates: vec![client],
                            insecure_skip_verify: true,
                            extended_master_secret: ExtendedMasterSecretType::Require,
                            verify_peer_certificate: Some(Arc::new(move |certs, _| {
                                if certs.first().is_some_and(|cert| {
                                    crypto::generate_fingerprint(cert) == peer_fingerprint
                                }) {
                                    Ok(())
                                } else {
                                    Err(webrtc_dtls::Error::ErrVerifyDataMismatch)
                                }
                            })),
                            ..Default::default()
                        },
                        true,
                        None,
                    )
                    .await
                    .unwrap();
                    send(&conn, ProtoEvent::EnterSession(Position::Left, 1)).await;
                    assert!(matches!(receive(&conn).await, ProtoEvent::Ack(1)));
                    let addr = next_entry(&mut emulation).await;
                    send(&conn, ProtoEvent::EnterSession(Position::Left, 1)).await;
                    assert!(matches!(receive(&conn).await, ProtoEvent::Ack(1)));
                    assert!(
                        tokio::time::timeout(Duration::from_millis(60), emulation.event())
                            .await
                            .is_err()
                    );
                    emulation.send_leave_event(addr);
                    assert!(matches!(receive(&conn).await, ProtoEvent::Leave(1)));
                    tokio::time::sleep(Duration::from_millis(60)).await;
                    send(&conn, ProtoEvent::EnterSession(Position::Left, 1)).await;
                    assert!(matches!(receive(&conn).await, ProtoEvent::Leave(1)));
                    send(&conn, ProtoEvent::Leave(1)).await;
                    assert!(matches!(receive(&conn).await, ProtoEvent::Ack(1)));
                    send(&conn, ProtoEvent::EnterSession(Position::Left, 1)).await;
                    send(&conn, ProtoEvent::Ping).await;
                    assert!(matches!(receive(&conn).await, ProtoEvent::Pong(true)));
                    send(&conn, ProtoEvent::EnterSession(Position::Left, 2)).await;
                    assert!(matches!(receive(&conn).await, ProtoEvent::Ack(2)));
                    assert_eq!(next_entry(&mut emulation).await, addr);
                    send(&conn, ProtoEvent::Leave(1)).await;
                    assert!(matches!(receive(&conn).await, ProtoEvent::Ack(1)));
                    send(&conn, ProtoEvent::EnterSession(Position::Left, 2)).await;
                    assert!(matches!(receive(&conn).await, ProtoEvent::Ack(2)));
                    assert!(
                        tokio::time::timeout(Duration::from_millis(60), emulation.event())
                            .await
                            .is_err()
                    );
                    send(&conn, ProtoEvent::Leave(2)).await;
                    assert!(matches!(receive(&conn).await, ProtoEvent::Ack(2)));
                    conn.close().await.unwrap();
                    emulation.terminate().await;
                })
                .await
                .expect("loopback handoff test timed out");
            })
            .await;
    }
}
