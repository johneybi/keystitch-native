//! Native event callbacks must not wait on the network's input consumer.
//! Combine adjacent pending motion, keeping all key and button transitions in
//! the same ordered queue. A burst of motion occupies a single queue entry.
use crate::{CaptureEvent, Position};
use input_event::{Event, PointerEvent};
use std::{
    sync::{Arc, Mutex},
    task::{Context, Poll},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

type Item = (Position, CaptureEvent);
type MotionSlot = Arc<Mutex<Option<Item>>>;
enum Queued {
    Event(Item),
    Motion(MotionSlot),
}

pub(crate) struct EventSender {
    tx: UnboundedSender<Queued>,
    last_motion: Option<MotionSlot>,
}
pub(crate) struct EventReceiver(UnboundedReceiver<Queued>);

pub(crate) fn channel() -> (EventSender, EventReceiver) {
    let (tx, rx) = unbounded_channel();
    (
        EventSender {
            tx,
            last_motion: None,
        },
        EventReceiver(rx),
    )
}

impl EventSender {
    pub(crate) fn send(&mut self, position: Position, event: CaptureEvent) -> bool {
        if let CaptureEvent::Input(Event::Pointer(PointerEvent::Motion { dx, dy, .. })) = event {
            if let Some(slot) = &self.last_motion {
                let mut queued = slot.lock().expect("motion slot");
                if let Some((
                    previous,
                    CaptureEvent::Input(Event::Pointer(PointerEvent::Motion {
                        dx: old_x,
                        dy: old_y,
                        ..
                    })),
                )) = queued.as_mut()
                {
                    if *previous == position {
                        *old_x += dx;
                        *old_y += dy;
                        return !self.tx.is_closed();
                    }
                }
            }
            let slot = Arc::new(Mutex::new(Some((position, event))));
            let ok = self.tx.send(Queued::Motion(slot.clone())).is_ok();
            self.last_motion = Some(slot);
            ok
        } else {
            // Keep all discrete transitions in their original order.
            self.last_motion = None;
            self.tx.send(Queued::Event((position, event))).is_ok()
        }
    }
}
impl EventReceiver {
    pub(crate) fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<Item>> {
        self.0.poll_recv(cx).map(|queued| {
            queued.map(|queued| match queued {
                Queued::Event(item) => item,
                Queued::Motion(slot) => slot
                    .lock()
                    .expect("motion slot")
                    .take()
                    .expect("single consumer"),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use input_event::{BTN_FORWARD, KeyboardEvent};
    #[test]
    fn motion_flood_does_not_drop_or_reorder_buttons_and_keys() {
        let (mut tx, mut rx) = channel();
        let pos = Position::Right;
        let motion = |dx| {
            CaptureEvent::Input(Event::Pointer(PointerEvent::Motion {
                time: 0,
                dx,
                dy: 0.,
            }))
        };
        let button = |state| {
            CaptureEvent::Input(Event::Pointer(PointerEvent::Button {
                time: 0,
                button: BTN_FORWARD,
                state,
            }))
        };
        let key = CaptureEvent::Input(Event::Keyboard(KeyboardEvent::Key {
            time: 0,
            key: 30,
            state: 1,
        }));
        assert!(tx.send(pos, CaptureEvent::Begin));
        for _ in 0..5000 {
            assert!(tx.send(pos, motion(1.)));
        }
        assert!(tx.send(pos, button(1)));
        for _ in 0..5000 {
            assert!(tx.send(pos, motion(1.)));
        }
        assert!(tx.send(pos, key));
        assert!(tx.send(pos, button(0)));
        let mut cx = Context::from_waker(futures::task::noop_waker_ref());
        for event in [
            CaptureEvent::Begin,
            motion(5000.),
            button(1),
            motion(5000.),
            key,
            button(0),
        ] {
            assert_eq!(rx.poll_recv(&mut cx), Poll::Ready(Some((pos, event))));
        }
        assert!(rx.poll_recv(&mut cx).is_pending());
        assert!(tx.send(pos, motion(3.)));
        assert_eq!(rx.poll_recv(&mut cx), Poll::Ready(Some((pos, motion(3.)))));
    }
}
