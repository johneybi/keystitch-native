//! Opt-in hybrid backend: physical keyboard reports via the local privileged helper,
//! upstream CGEvent pointer emulation in the unprivileged Lan Mouse process.
use super::{Emulation, EmulationHandle, macos::MacOSEmulation};
use crate::{EmulationCreationError, EmulationError};
use async_trait::async_trait;
use input_event::{Event, KeyboardEvent, scancode::Linux};
use keycode::{KeyMap, KeyMapping};
use std::{
    collections::{BTreeSet, HashMap},
    io,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UnixStream,
    time::timeout,
};

const SOCKET: &str = "/var/run/keystitch-vhid.sock";
const VERSION: u8 = 1;
const REPORT_SIZE: usize = 35;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Usage {
    Keyboard(u8),
    Fn,
}

fn usage(key: u32) -> Option<Usage> {
    // Linux KEY_FN (not yet in the upstream enum) maps to Apple vendor top case.
    if key == 464 {
        return Some(Usage::Fn);
    }
    let evdev = u16::try_from(key).ok()?;
    let mapping = KeyMap::from_key_mapping(KeyMapping::Evdev(evdev)).ok()?;
    // The keycode crate stores usage without its page. Round-trip through the
    // keyboard page to avoid interpreting consumer usages as unrelated keys.
    let keyboard = KeyMap::from_usb_code(0x07, mapping.usb).ok()?;
    if keyboard.evdev != evdev || !(4..=0xe7).contains(&keyboard.usb) {
        return None;
    }
    Some(Usage::Keyboard(keyboard.usb as u8))
}

#[derive(Default)]
struct Pressed(HashMap<EmulationHandle, BTreeSet<Usage>>);
impl Pressed {
    fn update(&mut self, handle: EmulationHandle, usage: Usage, down: bool) {
        if let Some(keys) = self.0.get_mut(&handle) {
            if down {
                keys.insert(usage);
            } else {
                keys.remove(&usage);
            }
        }
    }
    fn report(&self) -> io::Result<[u8; REPORT_SIZE]> {
        let mut frame = [0; REPORT_SIZE];
        frame[0] = VERSION;
        let keys: BTreeSet<_> = self.0.values().flat_map(|keys| keys.iter()).collect();
        let mut index = 3;
        for usage in keys {
            match *usage {
                Usage::Fn => frame[2] = 1,
                Usage::Keyboard(code @ 0xe0..=0xe7) => frame[1] |= 1 << (code - 0xe0),
                Usage::Keyboard(code) => {
                    if index == REPORT_SIZE {
                        return Err(io::Error::other(
                            "Virtual HID report exceeds 32 simultaneous keys",
                        ));
                    }
                    frame[index] = code;
                    index += 1;
                }
            }
        }
        Ok(frame)
    }
}

pub(crate) struct MacOsVhid {
    pointer: Option<MacOSEmulation>,
    socket: Option<UnixStream>,
    pressed: Pressed,
    last_report: Option<[u8; REPORT_SIZE]>,
    fn_f19_switch: bool,
}
impl MacOsVhid {
    pub(crate) async fn new(fn_f19_switch: bool) -> Result<Self, EmulationCreationError> {
        let pointer = Some(MacOSEmulation::new()?);
        Self::with_pointer(fn_f19_switch, pointer).await
    }
    pub(crate) async fn keyboard_probe() -> Result<Self, EmulationCreationError> {
        Self::with_pointer(true, None).await
    }
    async fn with_pointer(
        fn_f19_switch: bool,
        pointer: Option<MacOSEmulation>,
    ) -> Result<Self, EmulationCreationError> {
        let stream = connect_helper().await?;
        Ok(Self {
            pointer,
            socket: Some(stream),
            pressed: Pressed::default(),
            last_report: None,
            fn_f19_switch,
        })
    }
    async fn flush(&mut self) -> io::Result<()> {
        let Some(mut socket) = self.socket.take() else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "Virtual HID helper disconnected",
            ));
        };
        // Taking ownership also closes the socket on failure or cancellation. The helper releases all keys on EOF.
        let frame = self.pressed.report()?;
        if self.last_report != Some(frame) {
            send_report(&mut socket, &frame).await?;
            self.last_report = Some(frame);
        }
        self.socket = Some(socket);
        Ok(())
    }
    async fn switch_input_source(&mut self) -> io::Result<()> {
        let base = self.pressed.report()?;
        if base[1..].iter().any(|&byte| byte != 0) {
            log::warn!("Virtual HID input-source tap skipped while another key is held");
            return Ok(());
        }
        let Some(mut socket) = self.socket.take() else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "Virtual HID helper disconnected",
            ));
        };
        // Local timing matches the hardware benchmark. Subsequent remote key events
        // remain queued until Fn releases. Cancellation closes the socket (all keys up).
        play_fn_f19(&mut socket, base).await?;
        self.last_report = Some(base);
        self.socket = Some(socket);
        Ok(())
    }
}
async fn connect_helper() -> Result<UnixStream, EmulationCreationError> {
    let mut stream = timeout(IO_TIMEOUT, UnixStream::connect(SOCKET))
        .await
        .map_err(|_| {
            EmulationCreationError::MacOsVhid(io::Error::new(
                io::ErrorKind::TimedOut,
                "helper connection timed out",
            ))
        })?
        .map_err(EmulationCreationError::MacOsVhid)?;
    if stream
        .peer_cred()
        .map_err(EmulationCreationError::MacOsVhid)?
        .uid()
        != 0
    {
        return Err(EmulationCreationError::MacOsVhid(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "helper must run as root",
        )));
    }
    let ready = timeout(Duration::from_secs(15), stream.read_u8())
        .await
        .map_err(|_| {
            EmulationCreationError::MacOsVhid(io::Error::new(
                io::ErrorKind::TimedOut,
                "driver readiness timed out",
            ))
        })?
        .map_err(EmulationCreationError::MacOsVhid)?;
    if ready != VERSION {
        return Err(EmulationCreationError::MacOsVhid(io::Error::other(
            "incompatible helper protocol",
        )));
    }
    Ok(stream)
}

async fn send_report(socket: &mut UnixStream, frame: &[u8; REPORT_SIZE]) -> io::Result<()> {
    timeout(IO_TIMEOUT, async {
        socket.write_all(frame).await?;
        if socket.read_u8().await? != VERSION {
            return Err(io::Error::other("helper rejected HID report"));
        }
        Ok(())
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "HID report timed out"))?
}

async fn play_fn_f19(socket: &mut UnixStream, base: [u8; REPORT_SIZE]) -> io::Result<()> {
    let mut frame = base;
    frame[2] = 1;
    send_report(socket, &frame).await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    frame[3] = 0x6e;
    send_report(socket, &frame).await?;
    tokio::time::sleep(Duration::from_millis(35)).await;
    frame[3] = 0;
    send_report(socket, &frame).await?;
    tokio::time::sleep(Duration::from_millis(20)).await;
    send_report(socket, &base).await?;
    // A dispatcher ACK does not guarantee that the foreground IME has switched.
    // Keep queued typing behind a short guard measured by the browser harness.
    tokio::time::sleep(Duration::from_millis(20)).await;
    Ok(())
}

#[async_trait]
impl Emulation for MacOsVhid {
    async fn health_check(&mut self) -> Result<(), EmulationError> {
        // A repeated report changes no HID state, but its ACK tells us the
        // privileged helper and driver are still available even while idle.
        let mut socket = self.socket.take().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotConnected,
                "Virtual HID helper disconnected",
            )
        })?;
        let report = self.pressed.report()?;
        send_report(&mut socket, &report).await?;
        self.last_report = Some(report);
        self.socket = Some(socket);
        Ok(())
    }
    async fn consume(
        &mut self,
        event: Event,
        handle: EmulationHandle,
    ) -> Result<(), EmulationError> {
        match event {
            Event::Pointer(_) => match self.pointer.as_mut() {
                Some(pointer) => pointer.consume(event, handle).await,
                None => Ok(()),
            },
            Event::Keyboard(KeyboardEvent::Key { key, state, .. }) => {
                if self.fn_f19_switch && key == Linux::KeyHanguel as u32 {
                    if state == 1 {
                        self.switch_input_source().await?;
                    }
                    return Ok(());
                }
                if let Some(usage) = usage(key) {
                    self.pressed.update(handle, usage, state != 0);
                    self.flush().await?;
                } else {
                    log::debug!("Virtual HID: unsupported evdev key {key}");
                }
                Ok(())
            }
            // Physical modifier key reports already carry the modifier bits.
            Event::Keyboard(KeyboardEvent::Modifiers { .. }) => Ok(()),
        }
    }
    async fn create(&mut self, handle: EmulationHandle) {
        self.pressed.0.entry(handle).or_default();
        if let Some(pointer) = self.pointer.as_mut() {
            pointer.create(handle).await;
        }
    }
    async fn destroy(&mut self, handle: EmulationHandle) {
        self.pressed.0.remove(&handle);
        if let Err(e) = self.flush().await {
            log::warn!("Virtual HID release: {e}");
        }
        if let Some(pointer) = self.pointer.as_mut() {
            pointer.destroy(handle).await;
        }
    }
    async fn terminate(&mut self) {
        self.pressed.0.clear();
        if let Err(e) = self.flush().await {
            log::warn!("Virtual HID shutdown: {e}");
        }
        self.socket.take();
        if let Some(pointer) = self.pointer.as_mut() {
            pointer.terminate().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_key_mappings() {
        for (key, expected) in [
            (Linux::KeyA, 4),
            (Linux::KeyQ, 20),
            (Linux::Key0, 39),
            (Linux::KeyF19, 0x6e),
            (Linux::KeyHanguel, 0x90),
            (Linux::KeyHanja, 0x91),
            (Linux::KeyRightalt, 0xe6),
            (Linux::KeyLeftAlt, 0xe2),
            (Linux::KeyLeftMeta, 0xe3),
            (Linux::KeyLeftbrace, 0x2f),
            (Linux::KeyRightbrace, 0x30),
            (Linux::KeyRightmeta, 0xe7),
        ] {
            assert_eq!(usage(key as u32), Some(Usage::Keyboard(expected)));
        }
        assert_eq!(usage(464), Some(Usage::Fn));
        assert_eq!(usage(u32::MAX), None);
        assert_eq!(usage(Linux::KeyPlaypause as u32), None);
    }
    #[test]
    fn chord_and_multiple_handles_release_independently() {
        let mut p = Pressed::default();
        for id in [1, 2] {
            p.0.insert(id, BTreeSet::new());
        }
        p.update(1, Usage::Fn, true);
        p.update(1, Usage::Keyboard(0x6e), true);
        p.update(1, Usage::Keyboard(0xe3), true);
        p.update(2, Usage::Keyboard(0xe3), true);
        assert_eq!(&p.report().unwrap()[..5], &[1, 8, 1, 0x6e, 0]);
        p.0.remove(&1);
        assert_eq!(&p.report().unwrap()[..5], &[1, 8, 0, 0, 0]);
        p.0.remove(&2);
        assert_eq!(&p.report().unwrap()[..5], &[1, 0, 0, 0, 0]);
    }
    #[test]
    fn too_many_keys_fails_closed() {
        let mut p = Pressed::default();
        p.0.insert(1, (4..37).map(Usage::Keyboard).collect());
        assert!(p.report().is_err());
    }

    #[tokio::test]
    async fn socket_reports_require_protocol_ack() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let frame = Pressed::default().report().unwrap();
        let responder = async {
            let mut received = [0; REPORT_SIZE];
            server.read_exact(&mut received).await.unwrap();
            assert_eq!(received, frame);
            server.write_u8(VERSION).await.unwrap();
            server.read_exact(&mut received).await.unwrap();
            server.write_u8(0).await.unwrap();
        };
        let sender = async {
            assert!(send_report(&mut client, &frame).await.is_ok());
            assert!(send_report(&mut client, &frame).await.is_err());
        };
        tokio::join!(responder, sender);
    }
    /// Checks the production socket handshake without sending any non-empty HID report.
    #[tokio::test]
    #[ignore = "requires the official driver daemon and foreground helper"]
    async fn helper_hardware_probe() {
        let mut socket = connect_helper().await.unwrap();
        send_report(&mut socket, &Pressed::default().report().unwrap())
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn fn_f19_reports_are_serial_and_release_before_next_key() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let base = Pressed::default().report().unwrap();
        let start = std::time::Instant::now();
        let responder = async {
            for (fn_bit, key) in [(1, 0), (1, 0x6e), (1, 0), (0, 0)] {
                let mut received = [0; REPORT_SIZE];
                server.read_exact(&mut received).await.unwrap();
                assert_eq!((&received[..4]), &[VERSION, 0, fn_bit, key]);
                assert!(received[4..].iter().all(|&v| v == 0));
                server.write_u8(VERSION).await.unwrap();
            }
        };
        let sender = async {
            play_fn_f19(&mut client, base).await.unwrap();
        };
        tokio::join!(responder, sender);
        assert!(start.elapsed() >= Duration::from_millis(95));
    }
}
