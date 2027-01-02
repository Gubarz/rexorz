//! Physical keyboard positions and Rex key names.

use crate::{KeyEvent, Modifiers};

const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
const BASE: &str = "`1234567890-=[]\\;',./";

pub fn single_char(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let ch = chars.next()?;
    chars.next().is_none().then_some(ch)
}

pub fn us_base(ch: char) -> char {
    SHIFTED
        .find(ch)
        .map_or(ch.to_ascii_lowercase(), |i| char::from(BASE.as_bytes()[i]))
}

const PHYSICAL_ONLY_KEYS: &str = "backquote backslash bracket_left bracket_right comma equal intl_backslash intl_ro intl_yen minus
    period quote semicolon slash alt_left alt_right control_left control_right meta_left meta_right
    shift_left shift_right";

const NONPRINTING_KEYS: &str =
    "backspace caps_lock context_menu enter space tab convert kana_mode non_convert delete end help
    home insert page_down page_up arrow_down arrow_left arrow_right arrow_up num_lock numpad_add
    numpad_backspace numpad_clear numpad_clear_entry numpad_comma numpad_decimal numpad_divide
    numpad_enter numpad_equal numpad_memory_add numpad_memory_clear numpad_memory_recall
    numpad_memory_store numpad_memory_subtract numpad_multiply numpad_paren_left numpad_paren_right
    numpad_subtract numpad_separator numpad_up numpad_down numpad_right numpad_left numpad_begin
    numpad_home numpad_end numpad_insert numpad_delete numpad_page_up numpad_page_down escape fn
    fn_lock print_screen scroll_lock pause browser_back browser_favorites browser_forward
    browser_home browser_refresh browser_search browser_stop eject launch_app_1 launch_app_2
    launch_mail media_play_pause media_select media_stop media_track_next media_track_previous power
    sleep audio_volume_down audio_volume_mute audio_volume_up wake_up copy cut paste";

pub(crate) fn nonprinting_key(key: &str) -> bool {
    key.strip_prefix("numpad_")
        .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        || NONPRINTING_KEYS
            .split_ascii_whitespace()
            .any(|code| code == key)
}

pub fn is_shifted(ch: char) -> bool {
    SHIFTED.contains(ch)
}

pub fn us_shifted(ch: char) -> String {
    if let Some(i) = BASE.find(ch) {
        char::from(SHIFTED.as_bytes()[i]).to_string()
    } else {
        ch.to_uppercase().collect()
    }
}

impl Modifiers {
    /// Rex input events use Super and include Caps Lock independently of Shift.
    pub fn wire(self, caps: bool) -> String {
        let mut value = String::new();
        for (active, name) in [
            (self.shift, "shift"),
            (self.control, "ctrl"),
            (self.alt, "alt"),
            (self.platform, "super"),
            (caps, "caps_lock"),
        ] {
            if active {
                if !value.is_empty() {
                    value.push('+');
                }
                value.push_str(name);
            }
        }
        value
    }
}

impl KeyEvent<'_> {
    pub fn code(self) -> String {
        if self.is_keypad {
            let key = match self.key {
                "pageup" => "page_up",
                "pagedown" => "page_down",
                "clear" | "begin" => "begin",
                "return" => "enter",
                "+" => "add",
                "-" => "subtract",
                "*" => "multiply",
                "/" => "divide",
                "." => "decimal",
                "=" => "equal",
                "," => "comma",
                key => key,
            };
            let code = format!("numpad_{key}");
            if nonprinting_key(&code) {
                return code;
            }
        }
        if let Some(name) = self.xkb_key_name {
            let row: &[u8] = match &name[..2] {
                b"AE" => b"1234567890-=",
                b"AD" => b"qwertyuiop[]",
                b"AC" => b"asdfghjkl;'",
                b"AB" => b"zxcvbnm,./",
                _ => b"",
            };
            if name[2].is_ascii_digit() && name[3].is_ascii_digit() {
                let index = usize::from((name[2] - b'0') * 10 + name[3] - b'0');
                if let Some(ch) = index.checked_sub(1).and_then(|index| row.get(index)) {
                    return key_code(char::from(*ch).encode_utf8(&mut [0; 4]), true);
                }
            }
            match &name {
                b"TLDE" => return "backquote".into(),
                b"BKSL" => return "backslash".into(),
                b"LSGT" => return "intl_backslash".into(),
                b"AB11" => return "intl_ro".into(),
                b"AE13" => return "intl_yen".into(),
                _ => {}
            }
        }
        key_code(self.key, self.us_layout)
    }
}

pub fn key_code(key: &str, us: bool) -> String {
    let named = match key {
        "enter" | "backspace" | "delete" | "tab" | "insert" | "home" | "end" | "escape"
        | "space" | "pause" | "help" | "copy" | "cut" | "paste" => key,
        "up" => "arrow_up",
        "down" => "arrow_down",
        "left" => "arrow_left",
        "right" => "arrow_right",
        "pageup" => "page_up",
        "pagedown" => "page_down",
        "xf86audioplay" | "xf86audiopause" => "media_play_pause",
        "xf86audionext" => "media_track_next",
        "xf86audioprev" => "media_track_previous",
        "xf86audiostop" => "media_stop",
        "xf86audioraisevolume" => "audio_volume_up",
        "xf86audiolowervolume" => "audio_volume_down",
        "xf86audiomute" => "audio_volume_mute",
        "xf86favorites" => "browser_favorites",
        "xf86homepage" => "browser_home",
        "xf86refresh" => "browser_refresh",
        "xf86search" => "browser_search",
        "xf86stop" => "browser_stop",
        "back" => "browser_back",
        "forward" => "browser_forward",
        "print" => "print_screen",
        "menu" => "context_menu",
        "scroll_lock" | "num_lock" => key,
        "add" => "numpad_add",
        "subtract" => "numpad_subtract",
        "multiply" => "numpad_multiply",
        "divide" => "numpad_divide",
        "decimal" => "numpad_decimal",
        "separator" => "numpad_separator",
        key if key
            .strip_prefix('f')
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=25).contains(&n)) =>
        {
            key
        }
        key if key.len() > 1 && nonprinting_key(key) => key,
        _ => {
            if let Some(ch) = single_char(key).filter(|_| us).map(us_base) {
                if ch.is_ascii_alphabetic() {
                    return format!("key_{ch}");
                }
                if ch.is_ascii_digit() {
                    return format!("digit_{ch}");
                }
                match ch {
                    '`' => "backquote",
                    '\\' => "backslash",
                    '[' => "bracket_left",
                    ']' => "bracket_right",
                    ',' => "comma",
                    '=' => "equal",
                    '-' => "minus",
                    '.' => "period",
                    '\'' => "quote",
                    ';' => "semicolon",
                    '/' => "slash",
                    _ => "unidentified",
                }
            } else {
                "unidentified"
            }
        }
    };
    named.into()
}

pub fn physical_key(name: &str) -> Option<(String, Option<char>)> {
    if let Some(ch) = name
        .strip_prefix("key")
        .and_then(single_char)
        .filter(char::is_ascii_lowercase)
        .or_else(|| {
            name.strip_prefix("digit")
                .and_then(single_char)
                .filter(char::is_ascii_digit)
        })
    {
        return Some((key_code(ch.encode_utf8(&mut [0; 4]), true), Some(ch)));
    }
    if let Some(digit) = name
        .strip_prefix("numpad")
        .and_then(single_char)
        .filter(char::is_ascii_digit)
    {
        return Some((format!("numpad_{digit}"), None));
    }
    if name
        .strip_prefix('f')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=25).contains(&n) && name == format!("f{n}"))
    {
        return Some((name.to_owned(), None));
    }
    // W3C codes and Rex wire names differ only in casing and underscores.
    let code = NONPRINTING_KEYS
        .split_ascii_whitespace()
        .chain(PHYSICAL_ONLY_KEYS.split_ascii_whitespace())
        .find(|candidate| candidate.bytes().filter(|b| *b != b'_').eq(name.bytes()))?;
    let base = if code == "space" {
        Some(' ')
    } else {
        BASE.chars()
            .filter(|ch| !ch.is_ascii_digit())
            .find(|ch| key_code(ch.encode_utf8(&mut [0; 4]), true) == code)
    };
    Some((code.to_owned(), base))
}

#[cfg(test)]
mod tests {
    use super::{Modifiers, physical_key, us_base, us_shifted};

    #[test]
    fn wire_modifiers_keep_server_spelling_and_order() {
        let mods = Modifiers {
            platform: true,
            alt: true,
            control: true,
            shift: true,
            function: true,
        };
        assert_eq!(mods.wire(true), "shift+ctrl+alt+super+caps_lock");
        assert_eq!(Modifiers::default().wire(false), "");
        assert_eq!(Modifiers::default().wire(true), "caps_lock");
    }

    #[test]
    fn physical_key_names_and_shifted_punctuation_recover_the_base() {
        assert_eq!(physical_key("keyq"), Some(("key_q".into(), Some('q'))));
        assert_eq!(physical_key("slash"), Some(("slash".into(), Some('/'))));
        assert_eq!(physical_key("pageup"), Some(("page_up".into(), None)));
        assert_eq!(physical_key("unidentified"), None);
        assert_eq!(us_base('?'), '/');
        assert_eq!(us_shifted('/'), "?");
    }
}
