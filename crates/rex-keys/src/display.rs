use crate::{KeyChord, code::single_char};
use std::fmt;

impl KeyChord {
    fn write_modifiers(&self, out: &mut impl fmt::Write) -> fmt::Result {
        let mods = self.modifiers;
        for (pressed, name) in [
            (mods.control, "Ctrl"),
            (mods.alt, "Alt"),
            (mods.shift, "Shift"),
            (mods.platform, "Super"),
        ] {
            if pressed {
                write!(out, "{name}+")?;
            }
        }
        Ok(())
    }

    fn write_key(&self, out: &mut impl fmt::Write) -> fmt::Result {
        let key = self.physical().map_or(self.key.as_str(), |key| {
            key.strip_prefix("key")
                .or_else(|| key.strip_prefix("digit"))
                .filter(|suffix| suffix.len() == 1)
                .unwrap_or(key)
        });
        let name = match key {
            "esc" | "escape" => "Esc",
            "enter" | "return" => "Enter",
            "pgup" | "pageup" => "Page Up",
            "pgdown" | "pagedown" => "Page Down",
            "arrowleft" => "Left",
            "arrowright" => "Right",
            "arrowup" => "Up",
            "arrowdown" => "Down",
            "," | "comma" => "Comma",
            "+" => "Plus",
            _ => {
                let mut chars = key.chars();
                if let Some(first) = chars.next() {
                    write!(out, "{}", first.to_uppercase())?;
                    return out.write_str(chars.as_str());
                }
                return Ok(());
            }
        };
        out.write_str(name)
    }

    /// The keycap without its modifiers, as used in tab hints.
    pub fn key_label(&self) -> String {
        let mut label = String::new();
        let _ = self.write_key(&mut label);
        label
    }

    /// A single letter in a block shortcut is case-sensitive.
    pub fn block_label(spelling: &str) -> String {
        let chord = Self::parse(spelling);
        if single_char(&chord.key).is_some_and(char::is_alphabetic) {
            let mut label = String::new();
            let _ = chord.write_modifiers(&mut label);
            label.push_str(spelling.rsplit('+').next().unwrap_or(spelling));
            label
        } else {
            chord.to_string()
        }
    }
}

impl fmt::Display for KeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_modifiers(f)?;
        self.write_key(f)
    }
}
