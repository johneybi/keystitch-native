use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::StreamExt;
use input_capture::{
    CaptureError, CaptureEvent, CaptureHandle, InputCapture, InputCaptureError, Position,
    WindowIdentifier,
};
use input_event::{Event, KeyboardEvent, scancode};
use lan_mouse_proto::ProtoEvent;
use local_channel::mpsc::{Receiver, Sender, channel};
use tokio::task::{JoinHandle, spawn_local};
use tokio_util::sync::CancellationToken;

use crate::{
    connect::{LanMouseConnection, LanMouseConnectionError},
    handoff::OutgoingHandoff,
    ime_remap::ImeRemap,
};

pub(crate) struct Capture {
    cancellation_token: CancellationToken,
    request_tx: Sender<CaptureRequest>,
    task: JoinHandle<()>,
    event_rx: Receiver<ICaptureEvent>,
}

pub(crate) enum ICaptureEvent {
    /// a client was entered
    CaptureBegin(CaptureHandle),
    /// capture disabled
    CaptureDisabled,
    /// capture disabled
    CaptureEnabled,
    /// A (new) client was entered.
    /// In contrast to [`ICaptureEvent::CaptureBegin`] this
    /// event is only triggered when the capture was
    /// explicitly released in the meantime by
    /// either the remote client leaving its device region,
    /// a new device entering the screen or the release bind.
    ClientEntered(u64),
    /// The previously active client was left, i.e. capture
    /// was released for the given handle. Mirrors
    /// [`ICaptureEvent::ClientEntered`] for the leave side
    /// and fires on every release path (release-bind chord,
    /// remote `Leave`, explicit `Release` request, send
    /// failure, or destroy of the active capture).
    ClientLeft(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CaptureType {
    /// a normal input capture
    Default,
    /// A capture only interested in [`CaptureEvent::Begin`] events.
    /// The capture is released immediately, if there is no
    /// Default capture at the same position.
    EnterOnly,
}

#[derive(Clone, Debug)]
enum CaptureRequest {
    /// capture must release the mouse
    Release,
    /// add a capture client
    Create(CaptureHandle, Position, CaptureType),
    /// destory a capture client
    Destroy(CaptureHandle),
    /// reenable input capture
    Reenable,
    /// set release bind
    SetReleaseBind(Vec<scancode::Linux>),
    SetImeRemap(bool),
}

impl Capture {
    pub(crate) fn new(
        backend: Option<input_capture::Backend>,
        conn: LanMouseConnection,
        release_bind: Vec<scancode::Linux>,
        ime_remap: bool,
        window_identifier: Arc<Mutex<Option<WindowIdentifier>>>,
        notify_startup: Option<CancellationToken>,
    ) -> Self {
        let (request_tx, request_rx) = channel();
        let (event_tx, event_rx) = channel();
        let cancellation_token = CancellationToken::new();
        let capture_task = CaptureTask {
            active_client: None,
            backend,
            cancellation_token: cancellation_token.clone(),
            captures: Default::default(),
            conn,
            event_tx,
            request_rx,
            release_bind: Rc::new(RefCell::new(release_bind)),
            handoff: Default::default(),
            closing: HashMap::new(),
            ime_remap: ime_remap.then(ImeRemap::default),
            window_identifier,
            notify_startup,
        };
        let task = spawn_local(capture_task.run());
        Self {
            cancellation_token,
            request_tx,
            task,
            event_rx,
        }
    }

    pub(crate) fn reenable(&self) {
        self.request_tx
            .send(CaptureRequest::Reenable)
            .expect("channel closed");
    }

    pub(crate) async fn terminate(&mut self) {
        self.cancellation_token.cancel();
        log::debug!("terminating capture");
        if let Err(e) = (&mut self.task).await {
            log::warn!("{e}");
        }
    }

    pub(crate) fn create(
        &self,
        handle: CaptureHandle,
        pos: lan_mouse_ipc::Position,
        capture_type: CaptureType,
    ) {
        let pos = to_capture_pos(pos);
        self.request_tx
            .send(CaptureRequest::Create(handle, pos, capture_type))
            .expect("channel closed");
    }

    pub(crate) fn destroy(&self, handle: CaptureHandle) {
        self.request_tx
            .send(CaptureRequest::Destroy(handle))
            .expect("channel closed");
    }

    pub(crate) fn release(&self) {
        self.request_tx
            .send(CaptureRequest::Release)
            .expect("channel closed");
    }

    pub(crate) async fn event(&mut self) -> ICaptureEvent {
        self.event_rx.recv().await.expect("channel closed")
    }

    pub(crate) fn set_ime_remap(&mut self, enabled: bool) {
        let _ = self.request_tx.send(CaptureRequest::SetImeRemap(enabled));
    }

    pub(crate) fn set_release_bind(&mut self, bind: Vec<scancode::Linux>) {
        let _ = self.request_tx.send(CaptureRequest::SetReleaseBind(bind));
    }
}

/// debounce a statement `$st`, i.e. the statement is executed only if the
/// time since the previous execution is at least `$dur`.
/// `$prev` is used to keep track of this timestamp
macro_rules! debounce {
    ($prev:ident, $dur:expr, $st:stmt) => {
        let exec = match $prev.get() {
            None => true,
            Some(instant) if instant.elapsed() > $dur => true,
            _ => false,
        };
        if exec {
            $prev.replace(Some(Instant::now()));
            $st
        }
    };
}

struct CaptureTask {
    active_client: Option<CaptureHandle>,
    backend: Option<input_capture::Backend>,
    cancellation_token: CancellationToken,
    captures: Vec<(CaptureHandle, Position, CaptureType)>,
    conn: LanMouseConnection,
    event_tx: Sender<ICaptureEvent>,
    release_bind: Rc<RefCell<Vec<scancode::Linux>>>,
    request_rx: Receiver<CaptureRequest>,
    handoff: OutgoingHandoff,
    closing: HashMap<CaptureHandle, (u32, Instant)>,
    ime_remap: Option<ImeRemap>,
    window_identifier: Arc<Mutex<Option<WindowIdentifier>>>,
    notify_startup: Option<CancellationToken>,
}

impl CaptureTask {
    fn add_capture(&mut self, handle: CaptureHandle, pos: Position, capture_type: CaptureType) {
        self.captures.push((handle, pos, capture_type));
    }

    fn remove_capture(&mut self, handle: CaptureHandle) {
        self.captures.retain(|&(h, ..)| handle != h);
    }

    fn is_default_capture_at(&self, pos: Position) -> bool {
        self.captures
            .iter()
            .any(|&(_, p, t)| p == pos && t == CaptureType::Default)
    }

    fn get_pos(&self, handle: CaptureHandle) -> Position {
        self.captures
            .iter()
            .find(|(h, ..)| *h == handle)
            .expect("no such capture")
            .1
    }

    fn get_type(&self, handle: CaptureHandle) -> CaptureType {
        self.captures
            .iter()
            .find(|(h, ..)| *h == handle)
            .expect("no such capture")
            .2
    }

    async fn run(mut self) {
        if let Some(startup) = self.notify_startup.clone() {
            tokio::select! {
                _ = startup.cancelled() => {}
                _ = self.cancellation_token.cancelled() => return,
            }
        }
        let mut retry_delay = Duration::from_secs(1);
        loop {
            let started = Instant::now();
            if let Err(e) = self.do_capture().await {
                log::warn!("input capture exited: {e}");
            }
            if started.elapsed() > Duration::from_secs(30) {
                retry_delay = Duration::from_secs(1);
            }
            let retry = cfg!(any(windows, target_os = "macos"));
            let deadline = tokio::time::Instant::now() + retry_delay;
            retry_delay = (retry_delay * 2).min(Duration::from_secs(15));
            loop {
                tokio::select! {
                    _ = tokio::time::sleep_until(deadline), if retry => break,
                    r = self.request_rx.recv() => match r.expect("channel closed") {
                        CaptureRequest::Reenable => { retry_delay = Duration::from_secs(1); break; },
                        CaptureRequest::Create(h, p, t) => self.add_capture(h, p, t),
                        CaptureRequest::Destroy(h) => { self.remove_capture(h); self.conn.forget(h); },
                        CaptureRequest::Release => { /* nothing to do */ }
                        CaptureRequest::SetImeRemap(enabled) => self.ime_remap = enabled.then(ImeRemap::default),
                        CaptureRequest::SetReleaseBind(bind) => {
                            self.release_bind.borrow_mut().clone_from(&bind);
                        }
                    },
                    _ = self.cancellation_token.cancelled() => return,
                }
            }
        }
    }

    async fn do_capture(&mut self) -> Result<(), InputCaptureError> {
        /* allow cancelling capture request */
        let mut capture = tokio::select! {
            r = InputCapture::new(self.backend, self.window_identifier.clone()) => r?,
            _ = self.cancellation_token.cancelled() => return Ok(()),
        };

        let _capture_guard = DropGuard::new(
            self.event_tx.clone(),
            ICaptureEvent::CaptureEnabled,
            ICaptureEvent::CaptureDisabled,
        );

        /* create barriers for active clients */
        let r = self.create_captures(&mut capture).await;
        if let Err(e) = r {
            capture.terminate().await?;
            return Err(e.into());
        }

        let r = self.do_capture_session(&mut capture).await;
        if self.active_client.is_some() {
            if let Err(e) = self.release_capture(&mut capture).await {
                log::warn!("capture shutdown release: {e}");
            }
        }
        // FIXME replace with async drop when stabilized
        capture.terminate().await?;
        r
    }

    async fn create_captures(&mut self, capture: &mut InputCapture) -> Result<(), CaptureError> {
        let captures = self.captures.clone();
        for (handle, pos, capture_type) in captures {
            if capture_type == CaptureType::Default {
                self.conn.prepare(handle);
            }
            tokio::select! {
                r = capture.create(handle, pos) => r?,
                _ = self.cancellation_token.cancelled() => return Ok(()),
            }
        }
        Ok(())
    }

    async fn do_capture_session(
        &mut self,
        capture: &mut InputCapture,
    ) -> Result<(), InputCaptureError> {
        let mut maintenance = tokio::time::interval(Duration::from_millis(100));
        maintenance.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut reconnect = tokio::time::interval(Duration::from_secs(2));
        reconnect.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let deadline = self.ime_remap.as_ref().and_then(ImeRemap::deadline);
            let retry = self.handoff.deadline();
            tokio::select! {
                _ = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at.into()).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    if let (Some(handle), Some(remap)) = (self.active_client, self.ime_remap.as_mut()) {
                        let events = remap.expire(Instant::now());
                        self.send_input_events(capture, handle, events).await?;
                    }
                },
                _ = async {
                    match retry {
                        Some(at) => tokio::time::sleep_until(at.into()).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    if let Some(handle) = self.active_client {
                        if !self.handoff.retry(Instant::now()) {
                            log::warn!("handoff acknowledgement timed out");
                            self.release_capture(capture).await?;
                        } else {
                            self.send_enter(capture, handle).await?;
                        }
                    }
                },
                event = capture.next() => match event {
                    Some(event) => self.handle_capture_event(capture, event?).await?,
                    None => return Ok(()),
                },
                _ = reconnect.tick() => {
                    for &(handle, _, capture_type) in &self.captures {
                        if capture_type == CaptureType::Default { self.conn.prepare(handle); }
                    }
                },
                _ = maintenance.tick() => {
                    if let Some(handle) = self.active_client {
                        if self.handoff.wire_serial().is_some() && !self.conn.is_alive(handle) {
                            log::warn!("releasing capture: peer connection unavailable");
                            self.release_capture(capture).await?;
                        }
                    }
                    let now = Instant::now();
                    self.closing.retain(|_, (_, until)| now < *until);
                    for (&handle, &(serial, _)) in &self.closing {
                        if self.conn.is_alive(handle) {
                            let _ = self.conn.send(ProtoEvent::Leave(serial), handle).await;
                        }
                    }
                },
                (handle, event) = self.conn.recv() => {
                    if let ProtoEvent::Ack(serial) = event {
                        if self.closing.get(&handle).is_some_and(|(old, _)| *old == serial) {
                            self.closing.remove(&handle);
                            continue;
                        }
                    }
                    if self.active_client != Some(handle) { continue; }
                    match event {
                        ProtoEvent::Ack(serial) => {
                            if let Some(events) = self.handoff.acknowledge(serial) {
                                log::info!("client {handle} acknowledged handoff {serial}");
                                for event in events {
                                    if self.active_client != Some(handle) { break; }
                                    self.forward_input(capture, handle, event).await?;
                                }
                            }
                        }
                        ProtoEvent::Leave(serial) if self.handoff.matches_leave(serial) => {
                            log::info!("releasing capture: left remote client device region");
                            self.release_capture(capture).await?;
                        },
                        _ => {}
                    }
                },
                e = self.request_rx.recv() => match e.expect("channel closed") {
                    CaptureRequest::Reenable => { /* already active */ },
                    CaptureRequest::Release => self.release_capture(capture).await?,
                    CaptureRequest::Create(h, p, t) => {
                        self.add_capture(h, p, t);
                        if t == CaptureType::Default { self.conn.prepare(h); }
                        capture.create(h, p).await?;
                    }
                    CaptureRequest::Destroy(h) => {
                        // If the capture we're tearing down is the
                        // currently-active one, treat this as a
                        // release for hook purposes. The release_capture
                        // path also clears active_client and flushes
                        // pressed-key state to the peer; without this,
                        // `cli deactivate` (or a hostname change
                        // re-creating the client) would skip leave_hook.
                        if self.active_client == Some(h) {
                            self.release_capture(capture).await?;
                        }
                        self.closing.remove(&h);
                        self.conn.forget(h);
                        self.remove_capture(h);
                        capture.destroy(h).await?;
                    }
                    CaptureRequest::SetImeRemap(enabled) => {
                        if enabled != self.ime_remap.is_some() {
                            self.release_capture(capture).await?;
                            self.ime_remap = enabled.then(ImeRemap::default);
                        }
                    },
                    CaptureRequest::SetReleaseBind(bind) => {
                        self.release_bind.borrow_mut().clone_from(&bind);
                    }
                },
                _ = self.cancellation_token.cancelled() => break,
            }
        }
        Ok(())
    }

    async fn handle_capture_event(
        &mut self,
        capture: &mut InputCapture,
        event: (CaptureHandle, CaptureEvent),
    ) -> Result<(), CaptureError> {
        let (handle, event) = event;
        log::trace!("({handle}): {event:?}");

        if self.active_client == Some(handle) && capture.keys_pressed(&self.release_bind.borrow()) {
            log::info!("releasing capture: release-bind pressed");
            return self.release_capture(capture).await;
        }

        if event == CaptureEvent::Begin {
            self.event_tx
                .send(ICaptureEvent::CaptureBegin(handle))
                .expect("channel closed");
        }

        // enter only capture (for incoming connections)
        if self.get_type(handle) == CaptureType::EnterOnly {
            // if there is no active outgoing connection at the current capture,
            // we release the capture
            if event == CaptureEvent::Begin && !self.is_default_capture_at(self.get_pos(handle)) {
                log::info!("releasing capture: no active client at this position");
                capture.release().await?;
            }
            // we dont care about events from incoming handles except for releasing the capture
            return Ok(());
        }

        match event {
            CaptureEvent::Begin => {
                if self.active_client == Some(handle) {
                    return Ok(());
                }
                if self.active_client.is_some() {
                    return self.release_capture(capture).await;
                }
                self.closing.remove(&handle);
                self.handoff.begin(Instant::now());
                self.active_client = Some(handle);
                self.event_tx
                    .send(ICaptureEvent::ClientEntered(handle))
                    .expect("channel closed");
                self.send_enter(capture, handle).await
            }
            CaptureEvent::Input(event) if self.active_client == Some(handle) => {
                if self.handoff.wire_serial().is_some() {
                    self.forward_input(capture, handle, event).await
                } else if !self.handoff.buffer(event) {
                    log::warn!("handoff input buffer full");
                    self.release_capture(capture).await
                } else {
                    Ok(())
                }
            }
            CaptureEvent::Input(_) => Ok(()),
        }
    }

    async fn send_enter(
        &mut self,
        capture: &mut InputCapture,
        handle: CaptureHandle,
    ) -> Result<(), CaptureError> {
        let pos = to_proto_pos(self.get_pos(handle).opposite());
        if let Err(e) = self
            .conn
            .send(ProtoEvent::EnterSession(pos, self.handoff.serial()), handle)
            .await
        {
            if matches!(
                e,
                LanMouseConnectionError::NotConnected
                    | LanMouseConnectionError::TargetEmulationDisabled
            ) {
                // The handoff timeout returns control if readiness does not arrive.
                return Ok(());
            }
            const DUR: Duration = Duration::from_millis(500);
            debounce!(PREV_LOG, DUR, log::warn!("releasing capture: {e}"));
            self.release_capture(capture).await?;
        }
        Ok(())
    }

    async fn forward_input(
        &mut self,
        capture: &mut InputCapture,
        handle: CaptureHandle,
        event: Event,
    ) -> Result<(), CaptureError> {
        let events = match self.ime_remap.as_mut() {
            Some(remap) => remap.consume(event, Instant::now()),
            None => vec![event],
        };
        self.send_input_events(capture, handle, events).await
    }

    fn wire_input(event: Event, serial: u32) -> ProtoEvent {
        if serial == 0 {
            ProtoEvent::Input(event)
        } else {
            ProtoEvent::InputSession(event, serial)
        }
    }

    async fn send_input_events(
        &mut self,
        capture: &mut InputCapture,
        handle: CaptureHandle,
        events: Vec<Event>,
    ) -> Result<(), CaptureError> {
        let Some(serial) = self.handoff.wire_serial() else {
            return Ok(());
        };
        for event in events {
            if let Err(e) = self
                .conn
                .send(Self::wire_input(event, serial), handle)
                .await
            {
                log::warn!("releasing capture: {e}");
                return self.release_capture(capture).await;
            }
        }
        Ok(())
    }

    async fn release_capture(&mut self, capture: &mut InputCapture) -> Result<(), CaptureError> {
        let wire_serial = self.handoff.wire_serial();
        let leave_serial = wire_serial.unwrap_or(self.handoff.serial());
        self.handoff.clear();
        let mapped_releases = self.ime_remap.as_mut().map(ImeRemap::release_all);
        let physical_keys = capture.take_pressed_keys();
        // Restore local pointer control before network cleanup.
        let release_result = capture.release().await;
        // If we have an active client, notify them we're leaving
        if let Some(handle) = self.active_client.take() {
            // Surface the leave to the service layer so it can fire
            // the per-client leave_hook. Sent before the network
            // teardown below so we never race against the peer
            // disappearing.
            self.event_tx
                .send(ICaptureEvent::ClientLeft(handle))
                .expect("channel closed");
            // Synthesize key-up events for every key still held in the
            // capture's pressed_keys set BEFORE sending Leave. Without
            // this, pressing the release-bind chord (typically all four
            // modifiers) leaves the peer with phantom held modifiers:
            // the down events were forwarded while capture was active,
            // but the matching up events arrive after the local tap
            // flips to passthrough and never reach the peer. The peer
            // then runs every subsequent keystroke through those held
            // mods until its watchdog times out (1+ s) or our Leave
            // arrives — and Leave can be lost over UDP/DTLS.
            let releases = mapped_releases.unwrap_or_else(|| {
                physical_keys
                    .into_iter()
                    .map(|key| {
                        Event::Keyboard(KeyboardEvent::Key {
                            time: 0,
                            key: key as u32,
                            state: 0,
                        })
                    })
                    .collect()
            });
            if let Some(serial) = wire_serial {
                for event in releases {
                    if let Err(e) = self
                        .conn
                        .send(Self::wire_input(event, serial), handle)
                        .await
                    {
                        log::warn!("failed to send key-up to client {handle}: {e}");
                    }
                }
                // Reset the modifier mask too. The peer's input-emulation
                // layer keeps a separate XKB-style modifier state that's
                // updated by KeyboardEvent::Modifiers, distinct from the
                // pressed_keys set drained above. Without this, an
                // already-locked CapsLock would survive the release.
                let mods_zero = Self::wire_input(
                    Event::Keyboard(KeyboardEvent::Modifiers {
                        depressed: 0,
                        latched: 0,
                        locked: 0,
                        group: 0,
                    }),
                    serial,
                );
                if let Err(e) = self.conn.send(mods_zero, handle).await {
                    log::warn!("failed to reset modifiers on client {handle}: {e}");
                }
            }
            log::info!("sending Leave event to client {handle}");
            if self.conn.is_alive(handle) {
                self.closing.insert(
                    handle,
                    (leave_serial, Instant::now() + Duration::from_secs(2)),
                );
            }
            if let Err(e) = self
                .conn
                .send(ProtoEvent::Leave(leave_serial), handle)
                .await
            {
                log::warn!("failed to send Leave to client {handle}: {e}");
            }
        }
        release_result
    }
}

thread_local! {
    static PREV_LOG: Cell<Option<Instant>> = const { Cell::new(None) };
}

fn to_capture_pos(pos: lan_mouse_ipc::Position) -> input_capture::Position {
    match pos {
        lan_mouse_ipc::Position::Left => input_capture::Position::Left,
        lan_mouse_ipc::Position::Right => input_capture::Position::Right,
        lan_mouse_ipc::Position::Top => input_capture::Position::Top,
        lan_mouse_ipc::Position::Bottom => input_capture::Position::Bottom,
    }
}

fn to_proto_pos(pos: input_capture::Position) -> lan_mouse_proto::Position {
    match pos {
        input_capture::Position::Left => lan_mouse_proto::Position::Left,
        input_capture::Position::Right => lan_mouse_proto::Position::Right,
        input_capture::Position::Top => lan_mouse_proto::Position::Top,
        input_capture::Position::Bottom => lan_mouse_proto::Position::Bottom,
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
