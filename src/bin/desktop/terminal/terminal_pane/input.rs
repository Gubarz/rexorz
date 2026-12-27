//! Translate GPUI events into ordered Rex input and local terminal selection.
use super::{PaneUpload, TerminalPane};
use crate::terminal::{
    grid::{GridFrame, GridPoint},
    worker::Command,
};
use gpui::{
    AppContext, Bounds, ClipboardItem, Context, EntityInputHandler, KeyDownEvent, KeyUpEvent,
    Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    NavigationDirection, Pixels, Point, ScrollDelta, ScrollWheelEvent, UTF16Selection, Window,
};
use rex_api::connection::{
    Input, KeyAction, KeyInput, MouseAction, MouseButton as RexMouseButton, MouseInput,
    PixelPosition, WheelDeltaMode, WheelInput,
};
use std::{collections::HashMap, ops::Range};

const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
const BASE: &str = "`1234567890-=[]\\;',./";

#[derive(Default)]
pub(crate) struct InputState {
    pressed_keys: HashMap<String, bool>,
    mouse_buttons: Vec<MouseButton>,
    pub(super) workspace_focus_click: bool,
    ignored_click_count: usize,
    drag_anchor: Option<SelectionDrag>,
    pub(super) scrollbar_grab: Option<Pixels>,
    pub(crate) wheel_remainder: f32,
    alternate_wheel_remainder: f32,
    font_wheel_remainder: f32,
    ime_selection: Range<usize>,
}

#[derive(Clone, Copy)]
struct SelectionDrag {
    start: GridPoint,
    worker_selection: bool,
}

impl InputState {
    pub(super) fn retain_selection(
        &mut self,
        selection: &mut Option<(GridPoint, GridPoint)>,
        previous: &GridFrame,
        next: &GridFrame,
    ) {
        let range = (*selection).or_else(|| {
            self.drag_anchor
                .filter(|drag| !drag.worker_selection)
                .map(|drag| (drag.start, drag.start))
        });
        if let Some((start, end)) = range
            && !next.preserves_selection(previous, start, end)
        {
            *selection = None;
            self.drag_anchor = None;
        }
    }

    fn selection_click_count(&mut self, click_count: usize) -> usize {
        if click_count <= self.ignored_click_count {
            self.ignored_click_count = 0;
        }
        click_count - self.ignored_click_count
    }
}

fn modifiers(mods: Modifiers, caps: bool) -> String {
    [
        (mods.shift, "shift"),
        (mods.control, "ctrl"),
        (mods.alt, "alt"),
        (mods.platform, "super"),
        (caps, "caps_lock"),
    ]
    .into_iter()
    .filter_map(|(held, name)| held.then_some(name))
    .collect::<Vec<_>>()
    .join("+")
}

fn single_char(s: &str) -> Option<char> {
    let mut chars = s.chars();
    let ch = chars.next()?;
    chars.next().is_none().then_some(ch)
}

fn trim_single_line_paste(text: &mut String) {
    let command = text.trim_end_matches([' ', '\t', '\n', '\r']);
    if !command.contains(['\r', '\n']) {
        text.truncate(command.len());
    }
}

fn paste_needs_confirmation(text: &str) -> bool {
    text.chars().any(|ch| ch != '\t' && ch.is_control())
}

pub(crate) fn us_base(ch: char) -> char {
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

pub(crate) fn event_key_code(stroke: &Keystroke, us: bool) -> String {
    if stroke.is_keypad {
        let key = match stroke.key.as_str() {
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
    if let Some(name) = stroke.xkb_key_name {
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
                return key_code(&char::from(*ch).to_string(), true);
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
    key_code(&stroke.key, us)
}

pub(crate) fn key_code(key: &str, us: bool) -> String {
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

fn key_event(
    stroke: &Keystroke,
    mods: Modifiers,
    caps: bool,
    us: bool,
    action: KeyAction,
) -> KeyInput {
    let code = event_key_code(stroke, us);
    // Rex needs the printable base to encode Ctrl+C and its peers when the
    // physical key is unavailable. GPUI filters control bytes from key_char.
    let text = match stroke.key_char.as_deref() {
        Some(s) => s,
        None if code == "space" && !mods.control && !mods.alt && !mods.platform => " ",
        None if code == "unidentified"
            && mods.control
            && single_char(&stroke.key).is_some_and(|ch| ch.is_ascii_graphic()) =>
        {
            stroke.key.as_str()
        }
        None => "",
    };
    let unshifted = match (stroke.key.as_str(), single_char(text)) {
        ("space", _) => Some(' '),
        (_, Some(ch)) if !ch.is_ascii() => ch.to_lowercase().next(),
        (name, _) => single_char(name).map(|ch| {
            if us {
                us_base(ch)
            } else {
                ch.to_lowercase().next().unwrap_or(ch)
            }
        }),
    };
    KeyInput {
        key: code,
        mods: modifiers(mods, caps),
        consumed_mods: if mods.shift && stroke.key_char.is_some() {
            "shift"
        } else {
            ""
        }
        .into(),
        text: if action == KeyAction::Release {
            ""
        } else {
            text
        }
        .into(),
        unshifted_codepoint: unshifted.map_or(0, u32::from),
        composing: false,
        action,
    }
}

fn ime_key(text: &str) -> Input {
    Input::Key(KeyInput {
        text: text.into(),
        ..KeyInput::press("unidentified")
    })
}

fn option_key_event(
    stroke: &Keystroke,
    mut mods: Modifiers,
    caps: bool,
    us: bool,
    action: KeyAction,
    sides: [bool; 2],
    mode: &str,
) -> KeyInput {
    if mode == "alt" || (!mods.alt && !sides.contains(&true)) {
        return key_event(stroke, mods, caps, us, action);
    }
    let use_alt = match mode {
        "leftAlt" => sides[0],
        "rightAlt" => sides[1],
        _ => false,
    };
    let mut translated = stroke.clone();
    mods.alt = use_alt;
    if !use_alt
        && !mods.control
        && !mods.platform
        && us
        && let Some(ch) = single_char(&stroke.key)
    {
        // The US Mac Option layer when the Linux layout has no separate AltGr text.
        const BASES: &str = "abcdefghijklmnopqrstuvwxyz1234567890-=[]\\;',./`";
        const OPTION: &str = "å∫ç∂´ƒ©˙ˆ∆˚¬µ˜øπœ®ß†¨√∑≈¥Ω¡™£¢∞§¶•ªº–≠“‘«…æ≤≥÷`";
        const SHIFT_OPTION: &str = "ÅıÇÎ´Ï˝ÓˆÔÒÂ˜Ø∏Œ‰Íˇ¨◊„˛Á¸⁄€‹›ﬁﬂ‡°·‚—±”’»ÚÆ¯˘¿`";
        if let Some(index) = BASES.find(us_base(ch))
            && let Some(symbol) = (if mods.shift { SHIFT_OPTION } else { OPTION })
                .chars()
                .nth(index)
        {
            translated.key_char = Some(symbol.to_string());
        }
    }
    key_event(&translated, mods, caps, us, action)
}

/// Translate one Rex binding spelling into the same key payload the terminal
/// receives from its keyboard. The server encodes it using the live PTY modes.
pub(crate) fn chord_event(chord: &str) -> anyhow::Result<KeyInput> {
    use crate::workspace::workspace_keys::Chord;
    use anyhow::{Context as _, ensure};

    let Chord {
        modifiers: mods,
        key,
    } = Chord::parse(chord.trim());
    let (code, base) =
        if let Some(physical) = key.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            physical_key(physical).context("Unknown physical key code")?
        } else {
            let logical = match key.as_str() {
                "esc" => "escape",
                "return" => "enter",
                key => key,
            };
            let base = if logical == "space" {
                Some(' ')
            } else {
                single_char(logical)
            };
            let code = key_code(logical, true);
            ensure!(
                code != "unidentified" || base.is_some_and(|ch| !ch.is_control()),
                "Expected one key, such as ctrl+l or shift+[ArrowLeft]"
            );
            ensure!(
                base.is_none_or(|ch| !SHIFTED.contains(ch)),
                "Use shift and the unshifted key"
            );
            (code, base)
        };
    let text = base.map(|ch| {
        if mods.shift {
            if let Some(i) = BASE.find(ch) {
                char::from(SHIFTED.as_bytes()[i]).to_string()
            } else {
                ch.to_uppercase().collect()
            }
        } else {
            ch.to_string()
        }
    });
    Ok(KeyInput {
        mods: modifiers(mods, false),
        consumed_mods: if mods.shift && text.is_some() {
            "shift"
        } else {
            ""
        }
        .into(),
        unshifted_codepoint: base.map_or(0, u32::from),
        text: text.unwrap_or_default(),
        ..KeyInput::press(code)
    })
}

fn physical_key(name: &str) -> Option<(String, Option<char>)> {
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
        return Some((key_code(&ch.to_string(), true), Some(ch)));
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
            .find(|ch| key_code(&ch.to_string(), true) == code)
    };
    Some((code.to_owned(), base))
}

fn rex_mouse_button(button: MouseButton) -> RexMouseButton {
    match button {
        MouseButton::Left => RexMouseButton::Left,
        MouseButton::Middle => RexMouseButton::Middle,
        MouseButton::Right => RexMouseButton::Right,
        MouseButton::Navigate(NavigationDirection::Back) => RexMouseButton::Four,
        MouseButton::Navigate(NavigationDirection::Forward) => RexMouseButton::Five,
    }
}

impl TerminalPane {
    pub(crate) fn is_selecting(&self) -> bool {
        self.input.drag_anchor.is_some()
    }

    pub(crate) fn cancel_mouse_drag(&mut self, cx: &mut Context<Self>) {
        if self
            .input
            .drag_anchor
            .take()
            .is_some_and(|drag| drag.worker_selection)
        {
            self.enqueue(Command::EndMouseDrag, cx);
        }
    }

    pub(crate) fn send_chord(
        &mut self,
        chord: &str,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<impl Future<Output = anyhow::Result<()>> + use<>> {
        self.acknowledged_input(Input::DirectKey(chord_event(chord)?), cx)
    }

    pub(crate) fn acknowledged_input(
        &mut self,
        input: Input,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<impl Future<Output = anyhow::Result<()>> + use<>> {
        anyhow::ensure!(
            !self.read_only
                && !self.copy_input
                && (self.frame.is_some() || matches!(input, Input::Paste(_))),
            "Terminal input is unavailable"
        );
        let (reply, accepted) = tokio::sync::oneshot::channel();
        self.queue_input(input, Some(reply), cx);
        Ok(async move {
            accepted
                .await
                .map_err(|_| anyhow::anyhow!("Terminal disconnected before accepting input"))?
        })
    }

    pub(crate) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // On both Linux backends this also suppresses GPUI's fallback insertion
        // of key_char through EntityInputHandler. IME-only commits arrive there directly.
        cx.stop_propagation();
        let stroke = &event.keystroke;
        let mods = stroke.modifiers;
        if stroke.key == "insert" && mods == Modifiers::shift() && self.preedit.is_empty() {
            if !event.is_held {
                self.paste_primary(window, cx);
            }
            return;
        }
        // The workspace resolves its configurable shortcuts during capture.
        // Direct --block windows have no workspace keymap.
        if mods.control
            && !mods.alt
            && !mods.platform
            && window.window_handle().downcast::<Self>().is_some()
        {
            match stroke.key.as_str() {
                "c" if self.has_selection() => {
                    self.copy_selection(cx);
                    return;
                }
                "c" if mods.shift => {
                    self.forward_copy(event, window, cx);
                    return;
                }
                "v" => {
                    if !event.is_held {
                        self.paste_clipboard(window, cx);
                    }
                    return;
                }
                _ => {}
            }
        }
        self.forward_sequence(event, Vec::new(), window, cx);
    }

    pub(crate) fn has_selection(&self) -> bool {
        self.all_selected || self.selection.is_some()
    }

    pub(crate) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        if self.all_selected {
            let _ = self
                .commands
                .send(crate::terminal::worker::Command::CopyAll);
            return;
        }
        if let Some((start, end)) = self.selection
            && let Some(frame) = &self.frame
        {
            cx.write_to_clipboard(ClipboardItem::new_string(frame.selected_text(start, end)));
            self.copied_at = Some(std::time::Instant::now());
            cx.notify();
        }
    }

    pub(crate) fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.read_only || self.copy_input {
            return;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        let mut text = String::new();
        for entry in item.into_entries() {
            match entry {
                #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                gpui::ClipboardEntry::Files(paths) => {
                    self.upload(PaneUpload::Paths(paths), window, cx);
                    return;
                }
                gpui::ClipboardEntry::Image(image) => {
                    self.upload(PaneUpload::Image(image), window, cx);
                    return;
                }
                gpui::ClipboardEntry::String(value) => text.push_str(value.text()),
            }
        }
        self.paste_text(text, window, cx);
    }

    pub(super) fn answer_clipboard_query(
        &mut self,
        target: u8,
        received: std::time::Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focused = |pane: &Self, window: &Window| {
            !pane.read_only
                && pane.visible
                && pane.focus.is_focused(window)
                && window.is_window_active()
        };
        let continuously_focused =
            move |pane: &Self| pane.last_focus == Some(true) && pane.focus_changed_at <= received;
        if self.clipboard_prompt || !focused(self, window) || !continuously_focused(self) {
            return;
        }
        let policy = cx
            .global::<crate::Preferences>()
            .text(crate::settings::options::terminal::CLIPBOARD_READ);
        let allow = policy == "allow";
        let choice = (policy == "ask").then(|| {
            window.prompt(
                gpui::PromptLevel::Info,
                "Allow this terminal program to read your clipboard?",
                Some(&format!(
                    "Host {} · pane {}",
                    self.endpoint.socket.display(),
                    self.endpoint.block
                )),
                &[
                    gpui::PromptButton::cancel("Deny"),
                    gpui::PromptButton::ok("Allow Once"),
                ],
                cx,
            )
        });
        let prompted = choice.is_some();
        self.clipboard_prompt = prompted;
        cx.spawn_in(window, async move |pane, cx| {
            let allowed = if let Some(choice) = choice {
                choice.await == Ok(1)
            } else {
                allow
            };
            let _ = pane.update_in(cx, |pane, window, cx| {
                pane.clipboard_prompt = false;
                // The permission dialog takes focus and restores that same pane when dismissed.
                if !focused(pane, window) || (!prompted && !continuously_focused(pane)) {
                    return;
                }
                let text = if allowed {
                    #[cfg(target_os = "linux")]
                    let item = if target == b'p' {
                        cx.read_from_primary()
                    } else {
                        cx.read_from_clipboard()
                    };
                    #[cfg(not(target_os = "linux"))]
                    let item = (target == b'c').then(|| cx.read_from_clipboard()).flatten();
                    item.and_then(|item| item.text()).unwrap_or_default()
                } else {
                    String::new()
                };
                pane.send(
                    Input::ClipboardReply {
                        selection: target,
                        text,
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    fn paste_text(&mut self, mut text: String, window: &mut Window, cx: &mut Context<Self>) {
        use super::paste::{PASTE, PASTE_AND_DISABLE, PastePrompt};
        use crate::config::preferences::Change;
        use crate::settings::options::terminal::{TRIM_PASTE, WARN_BEFORE_PASTING};

        let prefs = cx.global::<crate::Preferences>();
        if prefs.flag(TRIM_PASTE) {
            trim_single_line_paste(&mut text);
        }
        if text.is_empty() || self.paste_pending {
            return;
        }
        if !prefs.flag(WARN_BEFORE_PASTING) || !paste_needs_confirmation(&text) {
            self.send(Input::Paste(text), cx);
            return;
        }

        self.paste_pending = true;
        let prompt = cx.new(|cx| PastePrompt::new(&text, cx));
        let choice = window.prompt_with_view(prompt, cx);
        cx.spawn_in(window, async move |pane, cx| {
            let choice = choice.await;
            let _ = pane.update_in(cx, |pane, _, cx| {
                pane.paste_pending = false;
                if !pane.visible || !matches!(choice, Ok(PASTE | PASTE_AND_DISABLE)) {
                    return;
                }
                if choice == Ok(PASTE_AND_DISABLE)
                    && let Err(error) = cx
                        .global::<crate::Preferences>()
                        .set(Change::Option(WARN_BEFORE_PASTING, false.into()))
                {
                    pane.status = Some(error.to_string().into());
                    cx.notify();
                }
                pane.send(Input::Paste(text), cx);
            });
        })
        .detach();
    }

    pub(crate) fn forward_sequence(
        &mut self,
        event: &KeyDownEvent,
        prefix: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.forward_key(event, Some(prefix), window, cx);
    }

    pub(crate) fn forward_copy(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.forward_key(event, None, window, cx);
    }

    fn forward_key(
        &mut self,
        event: &KeyDownEvent,
        prefix: Option<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stroke = &event.keystroke;
        if self.read_only {
            return;
        }
        if !self.preedit.is_empty() {
            // No backing editable document exists until the IME commits. Some
            // backends deliver a completed dead-key sequence as a single KeyDown.
            if let Some(text) = &stroke.key_char {
                self.preedit.clear();
                self.input.ime_selection = 0..0;
                self.send(ime_key(text), cx);
                cx.notify();
            }
            return;
        }
        let us = cx.keyboard_layout().name() == "English (US)";
        let mut modifiers = stroke.modifiers;
        modifiers.shift |= window.modifiers().shift;
        let pressed = self.input.pressed_keys.entry(key_id(stroke, us));
        let already_pressed = matches!(&pressed, std::collections::hash_map::Entry::Occupied(_));
        let direct = *pressed.or_insert(prefix.is_none());
        // X11 suppresses autorepeat release events but leaves is_held false.
        // Wayland also delivers synthetic text-input presses without releases.
        let held = event.is_held || (already_pressed && crate::compositor_name() == "X11");
        let action = if held {
            KeyAction::Repeat
        } else {
            KeyAction::Press
        };
        let event = option_key_event(
            stroke,
            modifiers,
            window.capslock().on,
            us,
            action,
            window.alt_keys(),
            cx.global::<crate::Preferences>()
                .text(crate::settings::options::terminal::OPTION),
        );
        let key = match prefix {
            _ if direct => Input::DirectKey(event),
            Some(prefix) if !prefix.is_empty() => Input::KeySequence { key: event, prefix },
            _ => Input::Key(event),
        };
        self.send(key, cx);
    }

    pub(crate) fn on_key_up(
        &mut self,
        event: &KeyUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let us = cx.keyboard_layout().name() == "English (US)";
        let stroke = &event.keystroke;
        // Shortcuts and composing keystrokes consumed locally have no matching
        // wire press. This also handles a modifier released before the letter.
        if let Some(direct) = self.input.pressed_keys.remove(&key_id(stroke, us)) {
            let mut mods = stroke.modifiers;
            mods.shift |= window.modifiers().shift;
            let key = option_key_event(
                stroke,
                mods,
                window.capslock().on,
                us,
                KeyAction::Release,
                window.alt_keys(),
                cx.global::<crate::Preferences>()
                    .text(crate::settings::options::terminal::OPTION),
            );
            self.send(
                if direct {
                    Input::DirectKey(key)
                } else {
                    Input::Key(key)
                },
                cx,
            );
        }
    }

    pub(crate) fn on_input_focus(&mut self, focused: bool, cx: &mut Context<Self>) {
        if !focused {
            self.cancel_mouse_drag(cx);
            self.input = InputState::default();
            self.preedit.clear();
            cx.notify();
        }
        if !self.read_only {
            if focused {
                self.send(Input::TakeOwnership, cx);
            }
            self.send(Input::Focus(focused), cx);
        }
    }

    pub(super) fn hit_cell(&self, position: Point<Pixels>) -> Option<GridPoint> {
        let frame = self.frame.as_ref()?;
        Some(
            self.metrics
                .point_at(self.grid_bounds(), position, frame.cols, frame.rows),
        )
    }

    fn block_pixel(&self, position: Point<Pixels>, window: &Window) -> Option<PixelPosition> {
        let scale = window.scale_factor();
        let frame = self.frame.as_ref()?;
        let axis = |offset: Pixels, cell_size: Pixels, cells: u16| {
            let extent = (f32::from(cell_size) * scale).round() * f32::from(cells);
            (f32::from(offset) * scale).clamp(0., (extent - 1.).max(0.)) as u32
        };
        Some(PixelPosition {
            x: axis(
                position.x - self.bounds.origin.x,
                self.metrics.width,
                frame.cols,
            ),
            y: axis(
                position.y - self.grid_bounds().origin.y,
                self.metrics.height,
                frame.rows,
            ),
        })
    }

    fn mouse_event(
        &mut self,
        position: Point<Pixels>,
        button: Option<MouseButton>,
        mods: Modifiers,
        action: MouseAction,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cell) = self.hit_cell(position) else {
            return;
        };
        let buttons = self
            .input
            .mouse_buttons
            .iter()
            .map(|b| (rex_mouse_button(*b), true))
            .collect();
        self.send(
            Input::Mouse(MouseInput {
                action,
                button: button.map_or(RexMouseButton::Unknown, rex_mouse_button),
                buttons: Some(buttons),
                mods: modifiers(mods, window.capslock().on),
                x: cell.col,
                y: cell.row,
                pixel: self.block_pixel(position, window),
            }),
            cx,
        );
    }

    pub(crate) fn capture_pointer_focus(&mut self, window: &Window) {
        self.input.workspace_focus_click = !self.focus.is_focused(window);
    }

    pub(crate) fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left {
            self.drag_origin = self.hit_cell(event.position);
        }
        let workspace_focus_click = std::mem::take(&mut self.input.workspace_focus_click);
        if !self.bounds.contains(&event.position) || self.copy_input {
            return;
        }
        let focus_only = workspace_focus_click
            || event.first_mouse
            || !window.is_window_active()
            || !self.focus.is_focused(window);
        self.focus.focus(window);
        if focus_only {
            self.input.ignored_click_count = event.click_count;
            cx.stop_propagation();
            return;
        }
        self.reclaim_size(cx);
        let click_count = self.input.selection_click_count(event.click_count);
        self.clear_all_selection(cx);
        let Some(cell) = self.hit_cell(event.position) else {
            return;
        };
        if event.button == MouseButton::Left
            && (event.modifiers.platform || event.modifiers.control || event.modifiers.shift)
            && self.open_terminal_link(
                self.links_at_pointer(event.position),
                event.modifiers.shift,
                window,
                cx,
            )
        {
            if !self.read_only && self.frame.as_ref().is_some_and(GridFrame::at_live_edge) {
                // Rex resolves the OSC 8 URL at the live cell on Ctrl+left release.
                let mods = Modifiers {
                    control: true,
                    ..Default::default()
                };
                self.input.mouse_buttons.push(MouseButton::Left);
                self.mouse_event(
                    event.position,
                    Some(MouseButton::Left),
                    mods,
                    MouseAction::Press,
                    window,
                    cx,
                );
                self.input
                    .mouse_buttons
                    .retain(|button| *button != MouseButton::Left);
                self.mouse_event(
                    event.position,
                    Some(MouseButton::Left),
                    mods,
                    MouseAction::Release,
                    window,
                    cx,
                );
            }
            cx.stop_propagation();
            return;
        }
        if !self.read_only
            && !event.modifiers.shift
            && self.frame.as_ref().is_some_and(|f| f.mouse_reporting)
        {
            if !self.input.mouse_buttons.contains(&event.button) {
                self.input.mouse_buttons.push(event.button);
            }
            self.mouse_event(
                event.position,
                Some(event.button),
                event.modifiers,
                MouseAction::Press,
                window,
                cx,
            );
        } else if event.button == MouseButton::Left {
            let unit = if event.modifiers.alt {
                Some(crate::terminal::grid::MouseSelectionUnit::Rectangle)
            } else {
                self.frame
                    .as_ref()
                    .and_then(|f| f.selectable_unit(cell, click_count))
            };
            self.input.drag_anchor = Some(SelectionDrag {
                start: cell,
                worker_selection: unit.is_some(),
            });
            if unit.is_some() {
                self.all_selected = true;
                self.enqueue(Command::BeginMouseSelection { start: cell, unit }, cx);
            }
            cx.notify();
        } else if event.button == MouseButton::Middle {
            match cx
                .global::<crate::Preferences>()
                .text(crate::settings::options::terminal::MIDDLE_PASTE)
            {
                "clipboard" => self.paste_clipboard(window, cx),
                "primary" => self.paste_primary(window, cx),
                _ => (),
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn paste_primary(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.read_only
            && !self.copy_input
            && let Some(text) = cx.read_from_primary().and_then(|item| item.text())
        {
            self.paste_text(text, window, cx);
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn paste_primary(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    pub(crate) fn copy_mouse_selection(&mut self, text: String, cx: &mut Context<Self>) {
        if cx
            .global::<crate::Preferences>()
            .flag(crate::settings::options::terminal::COPY_ON_SELECT)
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
            self.copied_at = Some(std::time::Instant::now());
        }
        #[cfg(target_os = "linux")]
        cx.write_to_primary(ClipboardItem::new_string(text));
    }

    pub(crate) fn links_at_pointer(&self, position: Point<Pixels>) -> Vec<String> {
        if self.grid_bounds().contains(&position)
            && let Some(point) = self.hit_cell(position)
            && let Some(frame) = self.frame.as_ref()
        {
            return frame.links_at(point);
        }
        Vec::new()
    }

    pub(crate) fn preview_source(
        &self,
        cx: &gpui::App,
    ) -> Option<crate::terminal::preview::Source> {
        let local = self.endpoint.remote_forwards.is_none();
        let host = cx
            .global::<crate::workspace::hosts::RemoteHosts>()
            .lease(&self.endpoint.socket)
            .map_or_else(
                || self.endpoint.socket.to_string_lossy().into_owned(),
                |host| host.endpoint().to_owned(),
            );
        Some(crate::terminal::preview::Source {
            socket: self.endpoint.socket.clone(),
            session: self.session.clone()?,
            block: self.endpoint.block.clone(),
            host,
            local,
            read_only: self.read_only,
        })
    }

    fn open_terminal_link(
        &self,
        mut links: Vec<String>,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(link) = links.first() else {
            return false;
        };
        let file = crate::terminal::preview::is_file_link(link);
        let forwards = self.endpoint.remote_forwards.clone();
        if !preview && !file {
            crate::terminal::preview::open_workspace_link(
                link,
                forwards.as_ref(),
                self.session.as_deref(),
                &self.endpoint.block,
                self.read_only,
                window,
                cx,
            );
        } else if let Some(source) = self.preview_source(cx) {
            if preview {
                let link = links.remove(0);
                if let Err(error) = crate::terminal::preview::open_with_pointer(
                    source,
                    vec![link],
                    0,
                    links,
                    forwards,
                    cx,
                ) {
                    crate::terminal::preview::show_file_error(&error, window, cx);
                }
            } else {
                crate::terminal::preview::open_file_link(source, &links, forwards, window, cx);
            }
        }
        true
    }

    pub(crate) fn on_mouse_up(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Left && self.input.scrollbar_grab.take().is_some() {
            cx.notify();
            return;
        }
        if let Some(index) = self
            .input
            .mouse_buttons
            .iter()
            .position(|b| *b == event.button)
        {
            self.input.mouse_buttons.remove(index);
            self.mouse_event(
                event.position,
                Some(event.button),
                event.modifiers,
                MouseAction::Release,
                window,
                cx,
            );
        } else if event.button == MouseButton::Left {
            self.update_mouse_selection(event.position, true, cx);
        }
    }

    pub(crate) fn on_selection_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.input.drag_anchor.is_none() {
            return;
        }
        if event.dragging() {
            self.update_mouse_selection(event.position, false, cx);
            cx.stop_propagation();
        } else {
            self.update_mouse_selection(event.position, true, cx);
        }
    }

    fn update_mouse_selection(
        &mut self,
        position: Point<Pixels>,
        finished: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(mut drag) = self.input.drag_anchor else {
            return;
        };
        if finished {
            self.input.drag_anchor = None;
        }
        let Some(frame) = &self.frame else {
            return;
        };
        let bounds = self.grid_bounds();
        let end = self
            .metrics
            .point_at(bounds, position, frame.cols, frame.rows);
        let edge = self.metrics.height * 0.5;
        let top = bounds.origin.y.max(self.bounds.origin.y);
        let bottom = (bounds.origin.y + self.metrics.height * f32::from(frame.rows))
            .min(self.bounds.origin.y + self.bounds.size.height);
        let direction = if finished || frame.alternate_screen || bottom - top <= edge * 2. {
            0
        } else if position.y < top + edge {
            -1
        } else if position.y >= bottom - edge {
            1
        } else {
            0
        };
        if direction != 0 && !drag.worker_selection {
            drag.worker_selection = true;
            self.input.drag_anchor = Some(drag);
            self.selection = None;
            self.all_selected = true;
            self.enqueue(
                Command::BeginMouseSelection {
                    start: drag.start,
                    unit: None,
                },
                cx,
            );
        }
        if drag.worker_selection {
            self.enqueue(
                Command::MoveMouseSelection {
                    end,
                    direction,
                    finished,
                },
                cx,
            );
        } else {
            self.selection = (drag.start != end).then_some((drag.start, end));
            if finished
                && self.selection.is_some()
                && let Some(frame) = &self.frame
            {
                self.copy_mouse_selection(frame.selected_text(drag.start, end), cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.read_only
            && self.focus.is_focused(window)
            && window.is_window_active()
            && self.bounds.contains(&event.position)
            && event
                .pressed_button
                .is_none_or(|button| self.input.mouse_buttons.contains(&button))
            && self.frame.as_ref().is_some_and(|frame| {
                if self.input.mouse_buttons.is_empty() {
                    !event.modifiers.shift && frame.mouse_motion
                } else {
                    frame.mouse_drag
                }
            })
        {
            self.mouse_event(
                event.position,
                event.pressed_button,
                event.modifiers,
                MouseAction::Motion,
                window,
                cx,
            );
        }
    }

    pub(crate) fn on_scroll_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let over_grid = self.bounds.contains(&event.position);
        if !over_grid && self.scrollable_frame(cx).is_none() {
            return;
        }
        if event.modifiers.control
            && cx
                .global::<crate::config::preferences::Preferences>()
                .flag(crate::settings::options::terminal::CTRL_SCROLL_FONT)
        {
            let rows = scroll_delta_rows(
                event.delta,
                self.metrics.height,
                &mut self.input.font_wheel_remainder,
            );
            if rows != 0 {
                self.adjust_font_size(-rows.signum() as i8, cx);
            }
            cx.stop_propagation();
            return;
        }
        let Some(frame) = &self.frame else {
            return;
        };
        if over_grid && !self.read_only && !event.modifiers.shift && frame.mouse_reporting {
            let cell =
                self.metrics
                    .point_at(self.grid_bounds(), event.position, frame.cols, frame.rows);
            let (dx, dy, mode) = match event.delta {
                ScrollDelta::Pixels(delta) => (
                    -f32::from(delta.x) * window.scale_factor(),
                    -f32::from(delta.y) * window.scale_factor(),
                    WheelDeltaMode::Pixel,
                ),
                ScrollDelta::Lines(delta) => (-delta.x, -delta.y, WheelDeltaMode::Line),
            };
            self.clear_all_selection(cx);
            self.send(
                Input::Wheel(WheelInput {
                    mods: modifiers(event.modifiers, window.capslock().on),
                    delta_x: dx,
                    delta_y: dy,
                    delta_z: 0.,
                    delta_mode: mode,
                    x: cell.col,
                    y: cell.row,
                    pixel: self.block_pixel(event.position, window),
                }),
                cx,
            );
        } else if !self.read_only && !event.modifiers.shift && frame.alternate_scroll {
            // Rex forwards wheel reports to applications that enable mouse tracking.
            // In the alternate screen, mode 1007 also allows scrolling via cursor keys.
            let rows = scroll_delta_rows(
                event.delta,
                self.metrics.height,
                &mut self.input.alternate_wheel_remainder,
            );
            if rows != 0 {
                self.clear_all_selection(cx);
                let key = KeyInput::press(if rows < 0 { "arrow_up" } else { "arrow_down" });
                for _ in 0..rows.unsigned_abs() {
                    self.send(Input::DirectKey(key.clone()), cx);
                }
            }
        } else {
            let rows = scroll_delta_rows(
                event.delta,
                self.metrics.height,
                &mut self.input.wheel_remainder,
            );
            if rows != 0 {
                self.selection = None;
                self.cancel_mouse_drag(cx);
            }
            if cx
                .global::<crate::Preferences>()
                .flag(crate::settings::options::terminal::SMOOTH_SCROLL)
            {
                self.enqueue(
                    crate::terminal::worker::Command::ScrollPixels {
                        rows,
                        fraction: self.input.wheel_remainder,
                    },
                    cx,
                );
            } else if rows != 0 {
                self.scroll_rows(rows, cx);
            }
            cx.notify();
        }
        cx.stop_propagation();
    }
}

// XI2 delivers precise scroll valuators in fractional lines. Wayland touchpads
// deliver pixels. Keep the remaining fraction for the following painted frame.
fn scroll_delta_rows(delta: ScrollDelta, cell_height: gpui::Pixels, remainder: &mut f32) -> isize {
    *remainder += match delta {
        ScrollDelta::Pixels(delta) => -f32::from(delta.y) / f32::from(cell_height),
        ScrollDelta::Lines(delta) => -delta.y,
    };
    let rows = remainder.trunc() as isize;
    *remainder -= rows as f32;
    rows
}

fn key_id(stroke: &Keystroke, us: bool) -> String {
    let code = event_key_code(stroke, us);
    if code == "unidentified" {
        stroke.key.to_lowercase()
    } else {
        code
    }
}

// GPUI ranges are UTF-16 offsets. Expand a split surrogate to a complete scalar.
pub(crate) fn utf16_range(text: &str, range: Range<usize>) -> (Range<usize>, Range<usize>) {
    let mut lower = (text.len(), text.encode_utf16().count());
    let mut upper = lower;
    let mut units = 0;
    for (i, ch) in text.char_indices() {
        let next = units + ch.len_utf16();
        if (units..next).contains(&range.start) {
            lower = (i, units);
        }
        if units >= range.end {
            upper = (i, units);
            break;
        }
        units = next;
    }
    (lower.0..upper.0.max(lower.0), lower.1..upper.1.max(lower.1))
}

pub(crate) fn replace_utf16(
    text: &mut String,
    range: Range<usize>,
    replacement: &str,
    selection: Option<Range<usize>>,
) -> (Range<usize>, Range<usize>) {
    let (bytes, units) = utf16_range(text, range);
    text.replace_range(bytes, replacement);
    let start = units.start;
    let len = replacement.encode_utf16().count();
    let selection = selection.unwrap_or(len..len);
    let low = selection.start.min(selection.end);
    let high = selection.start.max(selection.end);
    let (_, selection) = utf16_range(replacement, low..high);
    let selected = start + selection.start..start + selection.end;
    (start..start + len, selected)
}

impl EntityInputHandler for TerminalPane {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let (bytes, units) = utf16_range(&self.preedit, range);
        *adjusted_range = Some(units);
        Some(self.preedit[bytes].into())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        (!self.read_only).then(|| UTF16Selection {
            range: self.input.ime_selection.clone(),
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        (!self.preedit.is_empty()).then(|| 0..self.preedit.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.preedit.clear();
        self.input.ime_selection = 0..0;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        if let Some(range) = range {
            let (bytes, _) = utf16_range(&self.preedit, range);
            self.preedit.replace_range(bytes, text);
        } else {
            self.preedit = text.to_owned();
        }
        let committed = std::mem::take(&mut self.preedit);
        self.input.ime_selection = 0..0;
        if !text.is_empty() {
            self.send(ime_key(&committed), cx);
        }
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        let start = if let Some(range) = range {
            let (bytes, units) = utf16_range(&self.preedit, range);
            self.preedit.replace_range(bytes, text);
            units.start
        } else {
            self.preedit = text.to_owned();
            0
        };
        let count = text.encode_utf16().count();
        let selected = selected.unwrap_or(count..count);
        self.input.ime_selection = utf16_range(
            &self.preedit,
            start + selected.start.min(count)..start + selected.end.min(count),
        )
        .1;
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cursor = self.frame.as_ref()?.cursor?;
        let origin = gpui::point(
            bounds.origin.x,
            bounds.origin.y + self.grid_bounds().origin.y - self.bounds.origin.y,
        );
        Some(
            self.metrics
                .cell_bounds(Bounds::new(origin, bounds.size), cursor),
        )
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_selection_tracks_selected_text_across_frames() -> anyhow::Result<()> {
        use crate::terminal::grid::GridRenderer;
        use ghostty_vt::{
            Terminal,
            terminal::{Options, ScrollViewport},
        };

        let mut term = Terminal::new(Options {
            cols: 10,
            rows: 2,
            ..Default::default()
        })?;
        let mut renderer = GridRenderer::new()?;
        term.vt_write(b"first\r\nsecond");
        let initial = renderer.capture(&term)?;
        let start = GridPoint { row: 0, col: 4 };
        let end = GridPoint { row: 0, col: 0 };
        let mut selection = Some((start, end));
        let mut input = InputState::default();

        term.vt_write(b"!\x1b[1;7H*\x1b[2;1H");
        let unrelated = renderer.capture(&term)?;
        input.retain_selection(&mut selection, &initial, &unrelated);
        assert_eq!(selection, Some((start, end)));

        term.vt_write(b"\r\nthird");
        let live = renderer.capture(&term)?;
        input.retain_selection(&mut selection, &unrelated, &live);
        assert!(selection.is_none());

        term.scroll_viewport(ScrollViewport::Top);
        let history = renderer.capture(&term)?;
        selection = Some((start, end));
        input.drag_anchor = Some(SelectionDrag {
            start,
            worker_selection: false,
        });
        input.retain_selection(&mut selection, &live, &history);
        assert!(selection.is_none());
        assert!(input.drag_anchor.is_none());
        Ok(())
    }

    #[test]
    fn physical_binding_and_text_are_distinct_on_an_azerty_keyboard() {
        let stroke = Keystroke {
            xkb_key_name: Some(*b"AD01"),
            key: "a".into(),
            key_char: Some("a".into()),
            ..Keystroke::default()
        };
        assert_eq!(event_key_code(&stroke, false), "key_q");
        let event = key_event(
            &stroke,
            Modifiers::default(),
            false,
            false,
            KeyAction::Press,
        );
        assert_eq!(event.key, "key_q");
        assert_eq!(event.text, "a");
    }

    #[test]
    fn single_line_paste_preserves_leading_space_and_multiline_input() {
        for (text, expected) in [
            ("  cargo test  \r\n", "  cargo test"),
            ("one\ntwo \n", "one\ntwo \n"),
            ("\necho\n", "\necho\n"),
            ("é \t", "é"),
            ("  ", ""),
        ] {
            let mut text = text.to_owned();
            trim_single_line_paste(&mut text);
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn only_risky_terminal_text_requires_paste_confirmation() {
        for text in ["", "git status", "café\tΩ"] {
            assert!(!paste_needs_confirmation(text));
        }
        for text in [
            "first\nsecond",
            "command\n",
            "command\r",
            "first\r\nsecond",
            "\x03",
            "\x1b",
            "\u{0085}",
        ] {
            assert!(paste_needs_confirmation(text), "{text:?}");
        }
    }

    #[test]
    fn a_focus_press_does_not_start_a_selection_click_chain() {
        let mut input = InputState {
            ignored_click_count: 1,
            ..InputState::default()
        };
        assert_eq!(input.selection_click_count(2), 1);
        assert_eq!(input.selection_click_count(3), 2);

        assert_eq!(input.selection_click_count(1), 1);
        assert_eq!(input.selection_click_count(2), 2);
    }

    #[test]
    fn pixel_and_fractional_line_events_share_precise_scroll_positions() {
        use gpui::{point, px};
        let mut fraction = 0.;
        assert_eq!(
            scroll_delta_rows(
                ScrollDelta::Pixels(point(px(0.), px(6.))),
                px(24.),
                &mut fraction
            ),
            0
        );
        assert_eq!(fraction, -0.25);
        assert_eq!(
            scroll_delta_rows(ScrollDelta::Lines(point(0., 0.9)), px(24.), &mut fraction),
            -1
        );
        assert!((fraction + 0.15).abs() < 0.00001);
    }
    #[test]
    fn option_key_modes_preserve_left_right_and_layout_text() {
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        for (mode, sides, mods, text) in [
            ("alt", [true, false], "alt", "b"),
            ("leftAlt", [true, false], "alt", "b"),
            ("leftAlt", [false, true], "", "∫"),
            ("rightAlt", [true, false], "", "∫"),
            ("rightAlt", [false, true], "alt", "b"),
            ("characters", [true, false], "", "∫"),
        ] {
            let event = option_key_event(
                &stroke("b", Some("b"), alt),
                alt,
                false,
                true,
                KeyAction::Press,
                sides,
                mode,
            );
            assert_eq!(event.mods, mods);
            assert_eq!(event.text, text);
        }
        let local = option_key_event(
            &stroke("q", Some("@"), alt),
            alt,
            false,
            false,
            KeyAction::Press,
            [false, true],
            "characters",
        );
        assert_eq!(local.text, "@");
    }
    #[test]
    fn synthesizes_a_single_rex_key_using_logical_and_physical_spellings() -> anyhow::Result<()> {
        for (chord, code, mods, text) in [
            ("CTRL+L", "key_l", "ctrl", "l"),
            ("opt+[KeyB]", "key_b", "alt", "b"),
            ("Command+Shift+=", "equal", "shift+super", "+"),
            ("[Digit1]", "digit_1", "", "1"),
            ("Shift+[Slash]", "slash", "shift", "?"),
            ("[ArrowLeft]", "arrow_left", "", ""),
            ("[PageDown]", "page_down", "", ""),
            ("[Numpad1]", "numpad_1", "", ""),
            ("return", "enter", "", ""),
            ("browser_back", "browser_back", "", ""),
            ("media_play_pause", "media_play_pause", "", ""),
            ("numpad_up", "numpad_up", "", ""),
            ("numpad_1", "numpad_1", "", ""),
            ("f12", "f12", "", ""),
            ("ä", "unidentified", "", "ä"),
        ] {
            let event = chord_event(chord)?;
            assert_eq!(event.key, code, "{chord}");
            assert_eq!(event.mods, mods, "{chord}");
            assert_eq!(event.text, text, "{chord}");
            assert_eq!(event.action, KeyAction::Press);
        }
        for invalid in [
            "",
            "ctrl+",
            "ctrl++",
            "hyper+a",
            "ctrl+b>c",
            "[Unset]",
            "key_a",
            "shift_left",
            "digit_1",
            "backquote",
            "ctrl+\n",
        ] {
            assert!(chord_event(invalid).is_err(), "{invalid}");
        }
        Ok(())
    }

    fn stroke(key: &str, text: Option<&str>, modifiers: Modifiers) -> Keystroke {
        Keystroke {
            xkb_key_name: None,
            is_keypad: false,
            key: key.into(),
            key_char: text.map(str::to_owned),
            modifiers,
        }
    }

    #[test]
    fn reports_layout_text_and_known_physical_keys() {
        let ctrl = Modifiers::control();
        let key = key_event(
            &stroke("c", None, ctrl),
            ctrl,
            false,
            true,
            KeyAction::Press,
        );
        assert_eq!(
            (
                key.key.as_str(),
                key.mods.as_str(),
                key.text.as_str(),
                key.unshifted_codepoint
            ),
            ("key_c", "ctrl", "", 99)
        );
        let key = key_event(
            &stroke("c", None, ctrl),
            ctrl,
            false,
            false,
            KeyAction::Press,
        );
        assert_eq!(key.key, "unidentified");
        assert_eq!(key.text, "c");
        let shift = Modifiers::shift();
        let key = key_event(
            &stroke("?", Some("?"), Modifiers::default()),
            shift,
            false,
            true,
            KeyAction::Press,
        );
        assert_eq!(key.key, "slash");
        assert_eq!(key.unshifted_codepoint, u32::from('/'));
        assert_eq!(key.consumed_mods, "shift");
        let key = key_event(
            &stroke("q", Some("ą"), Modifiers::default()),
            Modifiers::default(),
            false,
            false,
            KeyAction::Press,
        );
        assert_eq!(key.key, "unidentified");
        assert_eq!(key.text, "ą");
        assert_eq!(key.unshifted_codepoint, u32::from('ą'));
    }

    #[test]
    fn space_reports_space_text_without_shortcut_modifiers() {
        let none = Modifiers::default();
        let shift = Modifiers::shift();
        for (mods, key_char, action, expected_text, expected_consumed) in [
            (none, Some(" "), KeyAction::Press, " ", ""),
            (none, None, KeyAction::Press, " ", ""),
            (none, None, KeyAction::Repeat, " ", ""),
            (none, Some(" "), KeyAction::Release, "", ""),
            (none, None, KeyAction::Release, "", ""),
            (shift, Some(" "), KeyAction::Press, " ", "shift"),
            (shift, None, KeyAction::Press, " ", ""),
            (Modifiers::control(), None, KeyAction::Press, "", ""),
            (Modifiers::alt(), None, KeyAction::Press, "", ""),
            (Modifiers::command(), None, KeyAction::Press, "", ""),
        ] {
            let key = key_event(&stroke("space", key_char, mods), mods, false, true, action);
            assert_eq!(key.key, "space");
            assert_eq!(key.text, expected_text);
            assert_eq!(key.consumed_mods, expected_consumed);
            assert_eq!(key.unshifted_codepoint, u32::from(' '));
        }
    }

    #[test]
    fn ime_ranges_preserve_unicode_boundaries() {
        let text = "a🦀本";
        let (bytes, units) = utf16_range(text, 2..3);
        assert_eq!(&text[bytes], "🦀");
        assert_eq!(units, 1..3);
        assert_eq!(utf16_range(text, 3..4).1, 3..4);
        assert_eq!(utf16_range(text, 99..99).1, 4..4);
    }

    #[test]
    fn marked_replacement_orders_and_snaps_selection_to_utf16_boundaries() {
        let mut text = "aXb".to_owned();
        let selection = Range { start: 2, end: 1 };
        let (marked, selected) = replace_utf16(&mut text, 1..2, "🦀!", Some(selection));
        assert_eq!(text, "a🦀!b");
        assert_eq!(marked, 1..4);
        assert_eq!(selected, 1..3);
    }
}
