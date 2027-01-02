//! Parsing and comparison for client keymap chords.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyChord {
    pub key: String,
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub platform: bool,
}

impl KeyChord {
    pub fn parse(mut key: &str) -> Self {
        let mut chord = Self::default();
        while let Some((modifier, rest)) = key.split_once('+') {
            match modifier.to_ascii_lowercase().as_str() {
                "cmd" | "command" | "super" | "meta" | "win" => chord.platform = true,
                "ctrl" | "control" => chord.control = true,
                "alt" | "option" | "opt" => chord.alt = true,
                "shift" => chord.shift = true,
                _ => break,
            }
            key = rest;
        }
        chord.key = key.to_lowercase();
        chord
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
    a.control == b.control
        && a.alt == b.alt
        && a.shift == b.shift
        && a.platform == b.platform
        && key(&a.key) == key(&b.key)
}

#[cfg(test)]
mod tests {
    use super::{KeyChord, equivalent_chord, same_chord};

    #[test]
    fn parsing_preserves_physical_keys_and_literal_plus() {
        let chord = KeyChord::parse("Control+OpT+Shift+Meta+[KeyX]");
        assert!(chord.control && chord.alt && chord.shift && chord.platform);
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
