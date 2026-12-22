//! Receiver-side mouse actions, resolved when a remote button is pressed.
use input_event::{
    BTN_BACK, BTN_FORWARD, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, Event, KeyboardEvent, PointerEvent,
    scancode::Linux,
};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

impl MouseButton {
    fn from_code(code: u32) -> Option<Self> {
        match code {
            BTN_LEFT => Some(Self::Left),
            BTN_RIGHT => Some(Self::Right),
            BTN_MIDDLE => Some(Self::Middle),
            BTN_BACK => Some(Self::Back),
            BTN_FORWARD => Some(Self::Forward),
            _ => None,
        }
    }
    fn code(self) -> u32 {
        match self {
            Self::Left => BTN_LEFT,
            Self::Right => BTN_RIGHT,
            Self::Middle => BTN_MIDDLE,
            Self::Back => BTN_BACK,
            Self::Forward => BTN_FORWARD,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum MouseAction {
    Button {
        button: MouseButton,
    },
    Shortcut {
        #[serde(deserialize_with = "valid_keys")]
        keys: Vec<Linux>,
    },
    HoldKeys {
        #[serde(deserialize_with = "valid_keys")]
        keys: Vec<Linux>,
    },
    Disabled,
}

fn valid_keys<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Linux>, D::Error> {
    let keys = Vec::<Linux>::deserialize(deserializer)?;
    let distinct: HashSet<_> = keys.iter().collect();
    if keys.is_empty() || keys.len() > 8 || distinct.len() != keys.len() {
        return Err(D::Error::custom(
            "a mouse keyboard action must contain 1–8 distinct keys in press order",
        ));
    }
    Ok(keys)
}

pub(crate) type MouseMappings = BTreeMap<MouseButton, MouseAction>;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) enum KeyAction {
    Key { key: Linux },
    Disabled,
}
pub(crate) type KeyboardMappings = HashMap<Linux, KeyAction>;

#[derive(Clone, Default)]
pub(crate) struct InputMappings {
    pub(crate) mouse: MouseMappings,
    pub(crate) keyboard: KeyboardMappings,
}

fn modifier_mask(code: u32) -> u32 {
    match Linux::try_from(code) {
        Ok(Linux::KeyLeftShift | Linux::KeyRightShift) => 1 << 0,
        Ok(Linux::KeyLeftCtrl | Linux::KeyRightCtrl) => 1 << 2,
        Ok(Linux::KeyLeftAlt | Linux::KeyRightalt) => 1 << 3,
        Ok(Linux::KeyLeftMeta | Linux::KeyRightmeta) => 1 << 6,
        _ => 0,
    }
}

#[derive(Debug)]
enum HeldAction {
    Button(u32),
    Keys(Vec<Linux>),
    Consumed,
}

/// One instance per remote handoff. Physical keys and button-generated keys
/// own the same output independently so releasing a mouse chord never releases
/// a modifier that the keyboard is still holding.
#[derive(Default)]
pub(crate) struct MouseMapper {
    buttons: HashMap<u32, HeldAction>,
    physical_keys: HashMap<u32, Option<u32>>,
    output_buttons: HashMap<u32, usize>,
    output_keys: HashMap<u32, usize>,
}

fn update_owners(owners: &mut HashMap<u32, usize>, code: u32, down: bool) -> bool {
    if down {
        let count = owners.entry(code).or_default();
        *count += 1;
        *count == 1
    } else if let Some(count) = owners.get_mut(&code) {
        *count -= 1;
        if *count == 0 {
            owners.remove(&code);
            true
        } else {
            false
        }
    } else {
        false
    }
}

impl MouseMapper {
    fn button(&mut self, code: u32, down: bool, time: u32, output: &mut Vec<Event>) {
        if update_owners(&mut self.output_buttons, code, down) {
            output.push(Event::Pointer(PointerEvent::Button {
                time,
                button: code,
                state: u32::from(down),
            }));
        }
    }
    fn key(&mut self, code: u32, down: bool, time: u32, output: &mut Vec<Event>) {
        if update_owners(&mut self.output_keys, code, down) {
            output.push(Event::Keyboard(KeyboardEvent::Key {
                time,
                key: code,
                state: u8::from(down),
            }));
        }
    }
    fn keys(&mut self, keys: &[Linux], down: bool, time: u32, output: &mut Vec<Event>) {
        if down {
            for &key in keys {
                self.key(key as u32, true, time, output);
            }
        } else {
            for &key in keys.iter().rev() {
                self.key(key as u32, false, time, output);
            }
        }
    }

    pub(crate) fn consume(
        &mut self,
        event: Event,
        mapping: &MouseMappings,
        keyboard: &KeyboardMappings,
    ) -> Vec<Event> {
        let mut output = Vec::new();
        match event {
            Event::Pointer(PointerEvent::Button {
                time,
                button,
                state: 1,
            }) => {
                if self.buttons.contains_key(&button) {
                    return output;
                }
                let action = MouseButton::from_code(button).and_then(|b| mapping.get(&b));
                let held = match action {
                    None => {
                        self.button(button, true, time, &mut output);
                        HeldAction::Button(button)
                    }
                    Some(MouseAction::Button { button }) => {
                        let code = button.code();
                        self.button(code, true, time, &mut output);
                        HeldAction::Button(code)
                    }
                    Some(MouseAction::Disabled) => HeldAction::Consumed,
                    Some(MouseAction::Shortcut { keys }) => {
                        self.keys(keys, true, time, &mut output);
                        self.keys(keys, false, time, &mut output);
                        HeldAction::Consumed
                    }
                    Some(MouseAction::HoldKeys { keys }) => {
                        self.keys(keys, true, time, &mut output);
                        HeldAction::Keys(keys.clone())
                    }
                };
                self.buttons.insert(button, held);
            }
            Event::Pointer(PointerEvent::Button {
                time,
                button,
                state: 0,
            }) => match self.buttons.remove(&button) {
                Some(HeldAction::Button(code)) => self.button(code, false, time, &mut output),
                Some(HeldAction::Keys(keys)) => self.keys(&keys, false, time, &mut output),
                _ => {}
            },
            Event::Pointer(PointerEvent::Button { .. }) => {}
            Event::Keyboard(KeyboardEvent::Key { time, key, state }) => {
                if state == 0 {
                    if let Some(Some(logical)) = self.physical_keys.remove(&key) {
                        self.key(logical, false, time, &mut output);
                    }
                } else if !self.physical_keys.contains_key(&key) {
                    let logical = match Linux::try_from(key).ok().and_then(|key| keyboard.get(&key))
                    {
                        Some(KeyAction::Key { key }) => Some(*key as u32),
                        Some(KeyAction::Disabled) => None,
                        None => Some(key),
                    };
                    self.physical_keys.insert(key, logical);
                    if let Some(logical) = logical {
                        self.key(logical, true, time, &mut output);
                    }
                }
            }
            Event::Keyboard(KeyboardEvent::Modifiers {
                depressed,
                latched,
                locked,
                group,
            }) => {
                // Replace mapped physical modifier bits with the logical
                // modifiers currently owned by either the keyboard or mouse.
                let replaced = self
                    .physical_keys
                    .iter()
                    .filter(|(physical, logical)| **logical != Some(**physical))
                    .fold(0, |mask, (&key, _)| mask | modifier_mask(key));
                let mapped = self
                    .output_keys
                    .keys()
                    .fold(0, |mask, &key| mask | modifier_mask(key));
                output.push(Event::Keyboard(KeyboardEvent::Modifiers {
                    depressed: (depressed & !replaced) | mapped,
                    latched,
                    locked,
                    group,
                }));
            }
            _ => output.push(event),
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn button(button: u32, state: u32) -> Event {
        Event::Pointer(PointerEvent::Button {
            time: 0,
            button,
            state,
        })
    }
    fn key(key: Linux, state: u8) -> Event {
        Event::Keyboard(KeyboardEvent::Key {
            time: 0,
            key: key as u32,
            state,
        })
    }
    #[test]
    fn default_and_swaps_keep_button_pairs_and_ignore_duplicate_events() {
        let mut mapper = MouseMapper::default();
        let default = MouseMappings::new();
        let mappings = MouseMappings::from([
            (
                MouseButton::Back,
                MouseAction::Button {
                    button: MouseButton::Forward,
                },
            ),
            (MouseButton::Middle, MouseAction::Disabled),
        ]);
        assert_eq!(
            mapper.consume(button(BTN_BACK, 1), &default, &KeyboardMappings::new()),
            [button(BTN_BACK, 1)]
        );
        assert!(
            mapper
                .consume(button(BTN_BACK, 1), &mappings, &KeyboardMappings::new())
                .is_empty()
        );
        assert_eq!(
            mapper.consume(button(BTN_BACK, 0), &mappings, &KeyboardMappings::new()),
            [button(BTN_BACK, 0)]
        );
        assert_eq!(
            mapper.consume(button(BTN_BACK, 1), &mappings, &KeyboardMappings::new()),
            [button(BTN_FORWARD, 1)]
        );
        assert!(
            mapper
                .consume(button(BTN_FORWARD, 1), &mappings, &KeyboardMappings::new())
                .is_empty()
        );
        assert!(
            mapper
                .consume(button(BTN_BACK, 0), &mappings, &KeyboardMappings::new())
                .is_empty()
        );
        assert_eq!(
            mapper.consume(button(BTN_FORWARD, 0), &mappings, &KeyboardMappings::new()),
            [button(BTN_FORWARD, 0)]
        );
        assert!(
            mapper
                .consume(button(BTN_MIDDLE, 1), &mappings, &KeyboardMappings::new())
                .is_empty()
        );
        assert!(
            mapper
                .consume(button(BTN_MIDDLE, 0), &mappings, &KeyboardMappings::new())
                .is_empty()
        );
    }
    #[test]
    fn shortcut_taps_once_and_preserves_a_held_keyboard_modifier() {
        let mut mapper = MouseMapper::default();
        let meta = Linux::KeyLeftMeta;
        let bracket = Linux::KeyRightbrace;
        let mappings = MouseMappings::from([(
            MouseButton::Forward,
            MouseAction::Shortcut {
                keys: vec![meta, bracket],
            },
        )]);
        assert_eq!(
            mapper.consume(button(BTN_FORWARD, 1), &mappings, &KeyboardMappings::new()),
            [key(meta, 1), key(bracket, 1), key(bracket, 0), key(meta, 0)]
        );
        assert!(
            mapper
                .consume(button(BTN_FORWARD, 1), &mappings, &KeyboardMappings::new())
                .is_empty()
        );
        assert!(
            mapper
                .consume(button(BTN_FORWARD, 0), &mappings, &KeyboardMappings::new())
                .is_empty()
        );
        assert_eq!(
            mapper.consume(key(meta, 1), &mappings, &KeyboardMappings::new()),
            [key(meta, 1)]
        );
        assert_eq!(
            mapper.consume(button(BTN_FORWARD, 1), &mappings, &KeyboardMappings::new()),
            [key(bracket, 1), key(bracket, 0)]
        );
        assert_eq!(
            mapper.consume(key(meta, 0), &mappings, &KeyboardMappings::new()),
            [key(meta, 0)]
        );
    }
    #[test]
    fn held_mapping_survives_reload_and_releases_only_last_owner() {
        let mut mapper = MouseMapper::default();
        let shift = Linux::KeyLeftShift;
        let mappings = MouseMappings::from([(
            MouseButton::Back,
            MouseAction::HoldKeys { keys: vec![shift] },
        )]);
        assert_eq!(
            mapper.consume(button(BTN_BACK, 1), &mappings, &KeyboardMappings::new()),
            [key(shift, 1)]
        );
        assert!(
            mapper
                .consume(key(shift, 1), &mappings, &KeyboardMappings::new())
                .is_empty()
        );
        assert!(
            mapper
                .consume(
                    button(BTN_BACK, 0),
                    &MouseMappings::new(),
                    &KeyboardMappings::new()
                )
                .is_empty()
        );
        assert_eq!(
            mapper.consume(key(shift, 0), &mappings, &KeyboardMappings::new()),
            [key(shift, 0)]
        );
    }
    #[test]
    fn config_validates_shortcut_keys_and_unknown_actions() {
        let config: MouseMappings = toml::from_str("back = { action = 'shortcut', keys = ['KeyLeftMeta', 'KeyLeftbrace'] }\nforward = { action = 'button', button = 'middle' }").unwrap();
        assert_eq!(
            toml::from_str::<MouseMappings>(&toml::to_string(&config).unwrap()).unwrap(),
            config
        );
        for invalid in [
            "back = { action = 'shortcut', keys = [] }",
            "back = { action = 'hold-keys', keys = ['KeyA', 'KeyA'] }",
            "back = { action = 'invalid' }",
            "wrong = { action = 'disabled' }",
        ] {
            assert!(toml::from_str::<MouseMappings>(invalid).is_err());
        }
    }
    #[test]
    fn keyboard_modifier_mapping_respects_shared_owners_and_reload() {
        let mut mapper = MouseMapper::default();
        let mouse = MouseMappings::new();
        let keyboard = KeyboardMappings::from([(
            Linux::KeyLeftCtrl,
            KeyAction::Key {
                key: Linux::KeyLeftMeta,
            },
        )]);
        assert_eq!(
            mapper.consume(key(Linux::KeyLeftCtrl, 1), &mouse, &keyboard),
            [key(Linux::KeyLeftMeta, 1)]
        );
        let modifiers = |depressed| {
            Event::Keyboard(KeyboardEvent::Modifiers {
                depressed,
                latched: 0,
                locked: 0,
                group: 0,
            })
        };
        assert_eq!(
            mapper.consume(modifiers(1 << 2), &mouse, &keyboard),
            [modifiers(1 << 6)]
        );
        assert!(
            mapper
                .consume(key(Linux::KeyLeftMeta, 1), &mouse, &keyboard)
                .is_empty()
        );
        assert!(
            mapper
                .consume(key(Linux::KeyLeftCtrl, 0), &mouse, &KeyboardMappings::new())
                .is_empty()
        );
        assert_eq!(
            mapper.consume(key(Linux::KeyLeftMeta, 0), &mouse, &KeyboardMappings::new()),
            [key(Linux::KeyLeftMeta, 0)]
        );
    }
}
