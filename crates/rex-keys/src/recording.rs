//! Record a canonical key sequence from keyboard events.

use crate::{
    KeyEvent, Modifiers,
    code::{nonprinting_key, single_char, us_base},
    equivalent_chord,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordOutcome {
    Changed,
    Cancel,
    Save,
    Invalid,
    Ignored,
}

impl KeyEvent<'_> {
    pub fn record(self, keys: &mut Vec<String>, held: bool, copy_mode: bool) -> RecordOutcome {
        let mut key = self.key.to_lowercase();
        let mods = self.modifiers;
        if self.us_layout && key.len() == 1 {
            key = us_base(char::from(key.as_bytes()[0])).to_string();
        }
        if matches!(key.as_str(), "escape" | "esc") {
            return RecordOutcome::Cancel;
        }
        if !copy_mode && mods == Modifiers::default() {
            match key.as_str() {
                "enter" | "return" => return RecordOutcome::Save,
                "backspace" => {
                    keys.pop();
                    return RecordOutcome::Changed;
                }
                _ => {}
            }
        }
        if held || matches!(key.as_str(), "control" | "alt" | "shift" | "super" | "meta") {
            return RecordOutcome::Ignored;
        }
        if key.is_empty()
            || !copy_mode
                && keys.is_empty()
                && single_char(&key).is_some()
                && !(mods.platform || mods.control || mods.alt)
        {
            return RecordOutcome::Invalid;
        }
        let code = self.code();
        if nonprinting_key(&code) && !equivalent_chord(&key, &code) {
            key = code;
        }
        let mut recorded = String::new();
        for (active, prefix) in [
            (mods.control, "ctrl+"),
            (mods.alt, "alt+"),
            (mods.shift, "shift+"),
            (mods.platform, "cmd+"),
        ] {
            if active {
                recorded.push_str(prefix);
            }
        }
        recorded.push_str(&key);
        keys.push(recorded);
        RecordOutcome::Changed
    }
}

#[cfg(test)]
mod tests {
    use super::{KeyEvent, Modifiers, RecordOutcome};

    fn event(key: &str) -> KeyEvent<'_> {
        KeyEvent {
            key,
            us_layout: true,
            ..Default::default()
        }
    }

    #[test]
    fn mode_recording_accepts_plain_typing_keys() {
        let mut keys = Vec::new();
        for key in ["h", "enter", "backspace"] {
            assert_eq!(
                event(key).record(&mut keys, false, true),
                RecordOutcome::Changed
            );
        }
        assert_eq!(keys, ["h", "enter", "backspace"]);
    }

    #[test]
    fn recorder_normalizes_all_modifiers_and_preserves_chord_order() {
        let mut keys = Vec::new();
        assert_eq!(
            event("q").record(&mut keys, false, false),
            RecordOutcome::Invalid
        );
        let modified = KeyEvent {
            modifiers: Modifiers {
                control: true,
                alt: true,
                shift: true,
                platform: true,
                ..Default::default()
            },
            ..event("Q")
        };
        modified.record(&mut keys, false, false);
        event("f").record(&mut keys, false, false);
        assert_eq!(keys, ["ctrl+alt+shift+cmd+q", "f"]);

        let mut shifted = Vec::new();
        KeyEvent {
            modifiers: Modifiers {
                platform: true,
                shift: true,
                ..Default::default()
            },
            ..event("}")
        }
        .record(&mut shifted, false, false);
        assert_eq!(shifted, ["shift+cmd+]"]);
        event("backspace").record(&mut keys, false, false);
        assert_eq!(keys, ["ctrl+alt+shift+cmd+q"]);
        assert_eq!(
            event("enter").record(&mut keys, false, false),
            RecordOutcome::Save
        );
        assert_eq!(
            event("escape").record(&mut keys, false, false),
            RecordOutcome::Cancel
        );
    }

    #[test]
    fn keypad_and_media_keys_round_trip_through_recording() {
        for input in [
            KeyEvent {
                is_keypad: true,
                ..event("up")
            },
            event("xf86audioplay"),
        ] {
            let mut keys = Vec::new();
            assert_eq!(
                input.record(&mut keys, false, false),
                RecordOutcome::Changed
            );
            assert!(input.stroke().matches(&crate::KeyChord::parse(&keys[0])));
        }
    }
}
