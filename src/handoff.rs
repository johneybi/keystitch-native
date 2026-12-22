//! State for a single cursor handoff. Session serials distinguish retries
//! and delayed datagrams from a later visit to the same screen.
use input_event::{Event, PointerEvent};
use std::time::{Duration, Instant};

pub(crate) const RETRY_INTERVAL: Duration = Duration::from_millis(50);
const ACK_TIMEOUT: Duration = Duration::from_millis(700);
const MAX_PENDING: usize = 128;

#[derive(Default)]
pub(crate) struct OutgoingHandoff {
    serial: u32,
    wire_serial: Option<u32>,
    next_retry: Option<Instant>,
    expires: Option<Instant>,
    pending: Vec<Event>,
}

impl OutgoingHandoff {
    pub(crate) fn begin(&mut self, now: Instant) {
        self.clear();
        self.serial = self.serial.wrapping_add(1).max(1);
        self.next_retry = Some(now + RETRY_INTERVAL);
        self.expires = Some(now + ACK_TIMEOUT);
    }

    pub(crate) fn serial(&self) -> u32 {
        self.serial
    }
    pub(crate) fn wire_serial(&self) -> Option<u32> {
        self.wire_serial
    }
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.next_retry
    }

    pub(crate) fn retry(&mut self, now: Instant) -> bool {
        if self.expires.is_none_or(|expires| now >= expires) {
            return false;
        }
        self.next_retry = Some(now + RETRY_INTERVAL);
        true
    }

    pub(crate) fn buffer(&mut self, event: Event) -> bool {
        // Motion can be combined without losing any button/key ordering.
        if let (
            Some(Event::Pointer(PointerEvent::Motion { dx, dy, .. })),
            Event::Pointer(PointerEvent::Motion { dx: x, dy: y, .. }),
        ) = (self.pending.last_mut(), event)
        {
            *dx += x;
            *dy += y;
            return true;
        }
        if self.pending.len() >= MAX_PENDING {
            return false;
        }
        self.pending.push(event);
        true
    }

    pub(crate) fn acknowledge(&mut self, serial: u32) -> Option<Vec<Event>> {
        if self.next_retry.is_none() || (serial != 0 && serial != self.serial) {
            return None;
        }
        self.wire_serial = Some(serial);
        self.next_retry = None;
        self.expires = None;
        Some(std::mem::take(&mut self.pending))
    }

    pub(crate) fn matches_leave(&self, serial: u32) -> bool {
        self.wire_serial
            .map_or(serial == self.serial || serial == 0, |current| {
                current == serial
            })
    }

    pub(crate) fn clear(&mut self) {
        self.wire_serial = None;
        self.next_retry = None;
        self.expires = None;
        self.pending.clear();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnterAction {
    Start,
    Ack,
    Return,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Active,
    Returning,
    Closed,
}

#[derive(Debug)]
pub(crate) struct IncomingHandoff {
    serial: u32,
    phase: Phase,
    last_return: Option<Instant>,
}

impl IncomingHandoff {
    pub(crate) fn new(serial: u32) -> Self {
        Self {
            serial,
            phase: Phase::Active,
            last_return: None,
        }
    }

    pub(crate) fn enter(&mut self, serial: u32) -> EnterAction {
        if serial == self.serial {
            return match self.phase {
                Phase::Active => EnterAction::Ack,
                Phase::Returning => EnterAction::Return,
                Phase::Closed if serial == 0 => {
                    *self = Self::new(serial);
                    EnterAction::Start
                }
                Phase::Closed => EnterAction::Ignore,
            };
        }
        // Only a newer nonzero serial can supersede an existing session.
        if serial != 0 && (self.serial == 0 || serial.wrapping_sub(self.serial) < 1 << 31) {
            *self = Self::new(serial);
            EnterAction::Start
        } else {
            EnterAction::Ignore
        }
    }

    pub(crate) fn accepts_input(&self, serial: u32) -> bool {
        self.phase == Phase::Active && self.serial == serial
    }

    pub(crate) fn begin_return(&mut self) -> bool {
        if self.phase != Phase::Active {
            return false;
        }
        self.phase = Phase::Returning;
        true
    }

    pub(crate) fn return_notice(&mut self, now: Instant) -> Option<u32> {
        if self.phase != Phase::Returning
            || self
                .last_return
                .is_some_and(|last| now.duration_since(last) < RETRY_INTERVAL)
        {
            return None;
        }
        self.last_return = Some(now);
        Some(self.serial)
    }

    pub(crate) fn close(&mut self, serial: u32) -> bool {
        if serial != self.serial && self.serial != 0 {
            if serial == 0 || serial.wrapping_sub(self.serial) >= 1 << 31 {
                return false;
            }
            self.serial = serial;
        }
        let active = self.phase != Phase::Closed;
        self.phase = Phase::Closed;
        active
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use input_event::{BTN_BACK, PointerEvent};
    #[test]
    fn delayed_enter_leave_and_input_cannot_reopen_old_handoff() {
        let now = Instant::now();
        let mut h = IncomingHandoff::new(5);
        assert_eq!(h.enter(5), EnterAction::Ack);
        assert!(h.begin_return());
        assert!(!h.accepts_input(5));
        assert_eq!(h.enter(5), EnterAction::Return);
        assert_eq!(h.return_notice(now), Some(5));
        assert_eq!(h.return_notice(now), None);
        assert_eq!(h.return_notice(now + RETRY_INTERVAL), Some(5));
        assert_eq!(h.enter(6), EnterAction::Start);
        assert!(!h.close(5));
        assert!(!h.accepts_input(5));
        assert!(h.accepts_input(6));
        assert!(h.close(6));
        assert_eq!(h.enter(6), EnterAction::Ignore);
        assert_eq!(h.enter(5), EnterAction::Ignore);
        // Leave can precede Enter on the network; the late Enter must not resurrect it.
        assert!(!h.close(7));
        assert_eq!(h.enter(7), EnterAction::Ignore);
        assert_eq!(h.enter(8), EnterAction::Start);
    }
    #[test]
    fn outgoing_buffers_order_and_rejects_old_ack_and_leave() {
        let now = Instant::now();
        let mut h = OutgoingHandoff::default();
        h.begin(now);
        let first = h.serial();
        h.begin(now);
        let second = h.serial();
        let motion = Event::Pointer(PointerEvent::Motion {
            time: 0,
            dx: 2.,
            dy: 3.,
        });
        let button = Event::Pointer(PointerEvent::Button {
            time: 0,
            button: BTN_BACK,
            state: 1,
        });
        assert!(h.buffer(motion));
        assert!(h.buffer(motion));
        assert!(h.buffer(button));
        assert!(h.acknowledge(first).is_none());
        assert!(!h.matches_leave(first));
        let events = h.acknowledge(second).unwrap();
        assert_eq!(
            events,
            [
                Event::Pointer(PointerEvent::Motion {
                    time: 0,
                    dx: 4.,
                    dy: 6.
                }),
                button
            ]
        );
        assert!(!h.matches_leave(0));
        assert!(h.acknowledge(second).is_none());
        h.begin(now);
        assert!(!h.retry(now + ACK_TIMEOUT));
    }
    #[test]
    fn legacy_ack_and_return_still_work() {
        let mut out = OutgoingHandoff::default();
        out.begin(Instant::now());
        assert!(out.acknowledge(0).is_some());
        assert!(out.matches_leave(0));
        let mut i = IncomingHandoff::new(0);
        assert_eq!(i.enter(0), EnterAction::Ack);
        assert!(i.begin_return());
        assert!(i.close(0));
        assert_eq!(i.enter(0), EnterAction::Start);
    }
}
