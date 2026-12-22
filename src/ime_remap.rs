//! Sender-side Right Alt/Hangul tap-hold mapping for the opt-in macOS profile.
use input_event::{Event, KeyboardEvent, PointerEvent, scancode::Linux};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const RIGHT_ALT: u32 = Linux::KeyRightalt as u32;
const HANGUL: u32 = Linux::KeyHanguel as u32;
const COMMAND: u32 = Linux::KeyRightmeta as u32;
const HOLD_DELAY: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(crate) struct ImeRemap {
    pending: Option<(u32, Instant)>,
    held: BTreeMap<u32, u32>,
}

fn key_event(key: u32, state: u8) -> Event {
    Event::Keyboard(KeyboardEvent::Key {
        time: 0,
        key,
        state,
    })
}

impl ImeRemap {
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.pending.map(|(_, deadline)| deadline)
    }

    fn press(&mut self, physical: u32, logical: u32, output: &mut Vec<Event>) {
        if self.held.contains_key(&physical) {
            return;
        }
        if !self.held.values().any(|&key| key == logical) {
            output.push(key_event(logical, 1));
        }
        self.held.insert(physical, logical);
    }

    fn release(&mut self, physical: u32, output: &mut Vec<Event>) {
        if let Some(logical) = self.held.remove(&physical) {
            if !self.held.values().any(|&key| key == logical) {
                output.push(key_event(logical, 0));
            }
        }
    }

    fn promote(&mut self, output: &mut Vec<Event>) {
        if let Some((physical, _)) = self.pending.take() {
            self.press(physical, COMMAND, output);
        }
    }

    pub(crate) fn expire(&mut self, now: Instant) -> Vec<Event> {
        let mut output = Vec::new();
        if self.deadline().is_some_and(|deadline| now >= deadline) {
            self.promote(&mut output);
        }
        output
    }

    pub(crate) fn consume(&mut self, event: Event, now: Instant) -> Vec<Event> {
        let mut output = self.expire(now);
        match event {
            Event::Keyboard(KeyboardEvent::Key { key, state, .. }) => {
                let source = matches!(key, RIGHT_ALT | HANGUL);
                if source && self.pending.is_some_and(|(physical, _)| physical == key) {
                    if state == 0 {
                        self.pending = None;
                        // A logical language-key tap; the selected receiver performs its native shortcut.
                        output.extend([key_event(HANGUL, 1), key_event(HANGUL, 0)]);
                    }
                } else if state == 0 {
                    self.release(key, &mut output);
                } else if !self.held.contains_key(&key) {
                    self.promote(&mut output);
                    if source && self.held.is_empty() {
                        self.pending = Some((key, now + HOLD_DELAY));
                    } else {
                        self.press(key, if source { COMMAND } else { key }, &mut output);
                    }
                }
            }
            Event::Pointer(
                PointerEvent::Button { state: 1, .. }
                | PointerEvent::Axis { .. }
                | PointerEvent::AxisDiscrete120 { .. },
            ) => {
                self.promote(&mut output);
                output.push(event);
            }
            // Windows provides physical modifier key events. Keeping the raw mask would
            // reintroduce Alt when the corresponding key was remapped to Command.
            Event::Keyboard(KeyboardEvent::Modifiers { .. }) => {}
            Event::Pointer(_) => output.push(event),
        }
        output
    }

    pub(crate) fn release_all(&mut self) -> Vec<Event> {
        self.pending = None;
        let mut output = Vec::new();
        while let Some((&physical, _)) = self.held.first_key_value() {
            self.release(physical, &mut output);
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: u32 = Linux::KeyA as u32;
    #[test]
    fn two_source_keys_tap_once_and_preserve_first_letter_order() {
        let mut remap = ImeRemap::default();
        let now = Instant::now();
        for source in [RIGHT_ALT, HANGUL] {
            for _ in 0..32 {
                assert!(remap.consume(key_event(source, 1), now).is_empty());
                assert!(remap.consume(key_event(source, 1), now).is_empty());
                assert_eq!(
                    remap.consume(key_event(source, 0), now + Duration::from_millis(30)),
                    [key_event(HANGUL, 1), key_event(HANGUL, 0)]
                );
                assert_eq!(
                    remap.consume(key_event(A, 1), now + Duration::from_millis(31)),
                    [key_event(A, 1)]
                );
                assert_eq!(
                    remap.consume(key_event(A, 0), now + Duration::from_millis(32)),
                    [key_event(A, 0)]
                );
            }
        }
    }
    #[test]
    fn chord_timer_and_pointer_promote_to_command() {
        let now = Instant::now();
        let mut remap = ImeRemap::default();
        remap.consume(key_event(RIGHT_ALT, 1), now);
        assert_eq!(
            remap.consume(key_event(A, 1), now),
            [key_event(COMMAND, 1), key_event(A, 1)]
        );
        assert_eq!(remap.consume(key_event(A, 0), now), [key_event(A, 0)]);
        assert_eq!(
            remap.consume(key_event(RIGHT_ALT, 0), now),
            [key_event(COMMAND, 0)]
        );
        remap.consume(key_event(HANGUL, 1), now);
        assert_eq!(remap.expire(now + HOLD_DELAY), [key_event(COMMAND, 1)]);
        assert_eq!(remap.release_all(), [key_event(COMMAND, 0)]);
        remap.consume(key_event(RIGHT_ALT, 1), now);
        let motion = Event::Pointer(PointerEvent::Motion {
            time: 0,
            dx: 1.0,
            dy: 0.0,
        });
        assert_eq!(remap.consume(motion, now), [motion]);
        let button = Event::Pointer(PointerEvent::Button {
            time: 0,
            button: input_event::BTN_LEFT,
            state: 1,
        });
        assert_eq!(remap.consume(button, now), [key_event(COMMAND, 1), button]);
    }
    #[test]
    fn release_cancels_pending_and_shared_command_is_reference_counted() {
        let now = Instant::now();
        let mut remap = ImeRemap::default();
        remap.consume(key_event(RIGHT_ALT, 1), now);
        assert!(remap.release_all().is_empty());
        assert!(remap.consume(key_event(RIGHT_ALT, 0), now).is_empty());
        assert_eq!(
            remap.consume(key_event(COMMAND, 1), now),
            [key_event(COMMAND, 1)]
        );
        assert!(remap.consume(key_event(HANGUL, 1), now).is_empty());
        assert!(remap.consume(key_event(COMMAND, 0), now).is_empty());
        assert_eq!(
            remap.consume(key_event(HANGUL, 0), now),
            [key_event(COMMAND, 0)]
        );
    }
    #[test]
    fn language_tap_round_trips_through_existing_wire_format() {
        use lan_mouse_proto::{MAX_EVENT_SIZE, ProtoEvent};
        let now = Instant::now();
        let mut remap = ImeRemap::default();
        remap.consume(key_event(RIGHT_ALT, 1), now);
        let events = remap.consume(key_event(RIGHT_ALT, 0), now);
        for (state, event) in events.into_iter().enumerate() {
            let (buffer, len): ([u8; MAX_EVENT_SIZE], usize) = ProtoEvent::Input(event).into();
            assert_eq!(len, 10);
            let ProtoEvent::Input(decoded) = ProtoEvent::try_from(buffer).unwrap() else {
                panic!("expected input event")
            };
            assert_eq!(decoded, key_event(HANGUL, (1 - state) as u8));
        }
    }
}
