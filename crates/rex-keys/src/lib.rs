//! Rex shortcut spelling, keyboard matching and recording.

pub mod code;
mod display;
pub mod recording;

use code::{nonprinting_key, single_char, us_base};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub platform: bool,
    pub function: bool,
}

/// A parsed entry in a shortcut sequence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyChord {
    pub key: String,
    pub modifiers: Modifiers,
}

impl KeyChord {
    pub fn parse(mut key: &str) -> Self {
        let mut modifiers = Modifiers::default();
        while let Some((modifier, rest)) = key.split_once('+') {
            match modifier.to_ascii_lowercase().as_str() {
                "cmd" | "command" | "super" | "meta" | "win" => modifiers.platform = true,
                "ctrl" | "control" => modifiers.control = true,
                "alt" | "option" | "opt" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                _ => break,
            }
            key = rest;
        }
        Self {
            key: key.to_lowercase(),
            modifiers,
        }
    }

    fn physical(&self) -> Option<&str> {
        self.key.strip_prefix('[')?.strip_suffix(']')
    }
}

/// The keyboard fields needed to translate one native key event.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyEvent<'a> {
    pub key: &'a str,
    pub modifiers: Modifiers,
    pub is_keypad: bool,
    pub xkb_key_name: Option<[u8; 4]>,
    pub us_layout: bool,
}

/// A normalized event retained while matching a shortcut sequence.
#[derive(Debug)]
pub struct Stroke {
    pub modifiers: Modifiers,
    logical: Option<String>,
    physical: String,
}

impl KeyEvent<'_> {
    pub fn stroke(self) -> Stroke {
        let logical = match self.key {
            // Keypad events use their physical name even in a logical binding.
            _ if self.is_keypad => None,
            "escape" => Some("esc".to_owned()),
            text if self.us_layout && text.len() == 1 => {
                Some(us_base(char::from(text.as_bytes()[0])).to_string())
            }
            text => Some(text.to_lowercase()),
        };
        Stroke {
            modifiers: self.modifiers,
            logical,
            physical: self.code(),
        }
    }
}

impl Stroke {
    pub fn logical(&self) -> &str {
        self.logical.as_deref().unwrap_or(&self.physical)
    }

    pub fn matches(&self, chord: &KeyChord) -> bool {
        if self.modifiers != chord.modifiers {
            return false;
        }
        if let Some(key) = chord.physical() {
            return key != "unidentified"
                && self.physical.bytes().filter(|b| *b != b'_').eq(key.bytes());
        }
        let logical = match chord.key.as_str() {
            "escape" => "esc",
            "return" => "enter",
            "pgup" => "pageup",
            "pgdown" => "pagedown",
            key => key,
        };
        logical == self.logical() || (logical == self.physical && nonprinting_key(logical))
    }

    pub fn matches_block_key(
        &self,
        chords: &[KeyChord],
        spelling: &[String],
        text: Option<&str>,
    ) -> bool {
        let ([chord], [key]) = (chords, spelling) else {
            return false;
        };
        // Block bindings use the character as typed, including case and punctuation.
        // Named and physical keys still use the ordinary modifier rules.
        if single_char(&chord.key).is_none() {
            return self.matches(chord);
        }
        let Some(ch) = key.chars().next_back() else {
            return false;
        };
        let mods = self.modifiers;
        let mut expected = chord.modifiers;
        if let Some(text) = text.filter(|s| !s.is_empty()) {
            // The typed character includes implicit Shift. Explicit Shift is still required.
            if text.chars().eq([ch]) {
                expected.shift |= mods.shift;
                return mods == expected;
            }
            if !mods.control && !mods.alt && !mods.platform && !expected.shift {
                return false;
            }
        }
        // Ctrl may yield a control byte and Alt may compose an unrelated glyph.
        let base = us_base(ch);
        expected.shift |= ch.is_uppercase() || base != ch;
        mods == expected && (self.logical() == chord.key || self.logical().chars().eq([base]))
    }
}

pub fn press_id(key: &str) -> String {
    if key.len() == 1 && key.is_ascii() {
        us_base(char::from(key.as_bytes()[0])).to_string()
    } else {
        key.to_lowercase()
    }
}

/// Compare complete key sequences, including their length.
pub fn same_chord(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equivalent_chord(a, b))
}

/// Match binding slots without changing how physical keys are stored or dispatched.
pub fn equivalent_chord(a: &str, b: &str) -> bool {
    fn key(key: &str) -> &str {
        match key {
            "return" => "enter",
            "escape" => "esc",
            "arrow_up" => "up",
            "arrow_down" => "down",
            "arrow_left" => "left",
            "arrow_right" => "right",
            "page_up" => "pageup",
            "page_down" => "pagedown",
            key => key
                .strip_prefix('[')
                .and_then(|key| key.strip_suffix(']'))
                .and_then(|key| {
                    key.strip_prefix("key")
                        .or_else(|| key.strip_prefix("digit"))
                })
                .filter(|key| key.len() == 1)
                .unwrap_or(key),
        }
    }

    let a = KeyChord::parse(a);
    let b = KeyChord::parse(b);
    a.modifiers == b.modifiers && key(&a.key) == key(&b.key)
}

#[cfg(test)]
mod tests {
    use super::{KeyChord, equivalent_chord, same_chord};

    #[test]
    fn parsing_preserves_physical_keys_and_literal_plus() {
        let chord = KeyChord::parse("Control+OpT+Shift+Meta+[KeyX]");
        let mods = chord.modifiers;
        assert!(mods.control && mods.alt && mods.shift && mods.platform);
        assert_eq!(chord.key, "[keyx]");
        assert_eq!(KeyChord::parse("ctrl++").key, "+");
        assert_eq!(KeyChord::parse("unknown+X").key, "unknown+x");
    }

    #[test]
    fn alias_comparison_respects_modifiers_and_sequence_length() {
        for (a, b) in [
            ("cmd+[Digit1]", "win+1"),
            ("super+[KeyX]", "command+x"),
            ("opt+return", "alt+Enter"),
            ("option+arrow_up", "alt+up"),
            ("control+page_up", "ctrl+pageup"),
            ("page_down", "PageDown"),
        ] {
            assert!(equivalent_chord(a, b), "{a} and {b}");
        }
        assert!(!equivalent_chord("shift+x", "x"));
        assert!(!equivalent_chord("[KeyTab]", "Tab"));
        let keys = ["ctrl+[KeyX]".into(), "escape".into()];
        assert!(same_chord(&keys, &["control+x".into(), "esc".into()]));
        assert!(!same_chord(&keys, &["ctrl+x".into()]));
    }
}

#[cfg(test)]
mod matching_tests {
    use super::{KeyChord, KeyEvent, Modifiers, press_id};

    #[test]
    fn nonprinting_bindings_match_native_key_names_and_positions() {
        for (native, logical, position) in [
            ("back", "browser_back", "[BrowserBack]"),
            ("xf86audioplay", "media_play_pause", "[MediaPlayPause]"),
            ("up", "numpad_up", "[NumpadUp]"),
        ] {
            let stroke = KeyEvent {
                key: native,
                is_keypad: native == "up",
                us_layout: true,
                ..Default::default()
            }
            .stroke();
            assert!(stroke.matches(&KeyChord::parse(logical)));
            assert!(stroke.matches(&KeyChord::parse(position)));
            if native == "up" {
                assert!(!stroke.matches(&KeyChord::parse("up")));
            }
        }
        let letter = KeyEvent {
            key: "q",
            us_layout: true,
            ..Default::default()
        }
        .stroke();
        assert!(!letter.matches(&KeyChord::parse("key_q")));
        assert!(letter.matches(&KeyChord::parse("[KeyQ]")));
    }

    #[test]
    fn keyboard_position_does_not_override_the_logical_letter() {
        let stroke = KeyEvent {
            key: "a",
            xkb_key_name: Some(*b"AD01"),
            ..Default::default()
        }
        .stroke();
        assert!(stroke.matches(&KeyChord::parse("a")));
        assert!(stroke.matches(&KeyChord::parse("[KeyQ]")));
        assert!(!stroke.matches(&KeyChord::parse("q")));
        assert_eq!(press_id("?"), press_id("/"));
    }

    #[test]
    fn block_keys_distinguish_case_and_translated_text() {
        for (wire, key, shift, text, expected) in [
            ("g", "g", true, Some("G"), false),
            ("G", "g", true, Some("G"), true),
            ("shift+g", "g", false, Some("g"), false),
            ("ctrl+f", "f", false, Some("\u{6}"), true),
            ("alt+f", "f", false, Some("ƒ"), true),
            ("ctrl+?", "/", true, None, true),
            ("ctrl+?", "/", false, None, false),
            ("pgup", "pageup", false, None, true),
            ("pgdown", "pagedown", false, None, true),
        ] {
            let stroke = KeyEvent {
                key,
                modifiers: Modifiers {
                    control: wire.starts_with("ctrl+"),
                    alt: wire.starts_with("alt+"),
                    shift,
                    ..Default::default()
                },
                us_layout: true,
                ..Default::default()
            }
            .stroke();
            assert_eq!(
                stroke.matches_block_key(&[KeyChord::parse(wire)], &[wire.into()], text),
                expected,
                "{wire}"
            );
        }
    }

    #[test]
    fn keycaps_omit_modifiers_and_block_labels_preserve_letter_case() {
        let chord = KeyChord::parse("cmd+ctrl+shift+alt+[Digit2]");
        assert_eq!(chord.to_string(), "Ctrl+Alt+Shift+Super+2");
        assert_eq!(chord.key_label(), "2");
        for (spelling, label) in [
            ("g", "g"),
            ("G", "G"),
            ("ctrl+f", "Ctrl+f"),
            ("pgdown", "Page Down"),
            ("shift+tab", "Shift+Tab"),
            ("ctrl++", "Ctrl+Plus"),
        ] {
            assert_eq!(KeyChord::block_label(spelling), label);
        }
    }
}
