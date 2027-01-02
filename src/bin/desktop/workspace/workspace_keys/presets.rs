//! Built-in tmux (prefix sequence) and Zellij (modal key table) keybinding presets.
//!
//! Each preset is sent as an additional `defaults` layer stacked above Rex's
//! standard Super/Cmd defaults and beneath `~/.config/rex/init.lua` and user-recorded
//! shortcut overrides.
use crate::config::preferences::KeybindPreset;
use rex_api::workspace::keymap::{KeyBinding, KeymapLayer};
use serde_json::{Value, json};

pub(super) const TMUX_LAYER: &str = "tmux";
pub(super) const ZELLIJ_LAYER: &str = "zellij";
pub(super) const ZELLIJ_LOCKED: &str = "locked";

const ZELLIJ_MODES: &[(&str, &str)] = &[
    ("pane", "ctrl+p"),
    ("tab", "ctrl+t"),
    ("resize", "ctrl+n"),
    ("move", "ctrl+h"),
    ("scroll", "ctrl+s"),
    ("session", "ctrl+o"),
];

pub(super) fn extra_layers(preset: KeybindPreset) -> Vec<KeymapLayer> {
    let (name, bindings) = match preset {
        KeybindPreset::Default => return Vec::new(),
        KeybindPreset::Tmux => (TMUX_LAYER, tmux_bindings()),
        KeybindPreset::Zellij => (ZELLIJ_LAYER, zellij_bindings()),
    };
    vec![KeymapLayer {
        name: name.into(),
        bindings,
        ..Default::default()
    }]
}

pub(super) fn is_passthrough_mode(mode: &str, from_zellij: bool) -> bool {
    from_zellij && mode == ZELLIJ_LOCKED
}

pub(super) fn is_exclusive_mode(mode: &str, from_zellij: bool) -> bool {
    from_zellij && ZELLIJ_MODES.iter().any(|(name, _)| *name == mode)
}

pub(super) fn exits_mode(mode: &str, action: &str, source: Option<&str>) -> bool {
    if source != Some(ZELLIJ_LAYER) {
        return false;
    }
    match mode {
        "pane" => matches!(
            action,
            "pane.split.auto"
                | "pane.split.down"
                | "pane.split.right"
                | "pane.close"
                | "pane.zoom"
                | "pane.float"
                | "pane.new_floating"
                | "pane.minimize_all_floating"
                | "pane.rename"
                | "client.pane_header.reveal"
        ),
        "tab" => matches!(
            action,
            "client.tab.new"
                | "client.tab.close"
                | "client.tab.rename"
                | "client.tab.goto"
                | "pane.move_to_new_tab"
                | "pane.move_to_tab"
        ),
        "resize" => action == "pane.balance",
        "scroll" => matches!(action, "client.find.open" | "pane.copy_mode.enter"),
        "session" => matches!(
            action,
            "client.window.close"
                | "session.switch"
                | "session.new"
                | "session.rename"
                | "client.palette.toggle"
                | "pane.go_to"
        ),
        _ => false,
    }
}

pub(super) fn mode_banner(
    mode: &str,
    from_zellij: bool,
) -> Option<(&'static str, &'static [&'static str])> {
    if !from_zellij {
        return None;
    }
    Some(match mode {
        ZELLIJ_LOCKED => ("LOCKED", &["Ctrl+g  Unlock"]),
        "pane" => (
            "PANE",
            &[
                "h/j/k/l  Focus",
                "n  New",
                "d  Down",
                "r  Right",
                "x  Close",
                "f  Zoom",
                "w  Float",
                "e  Embed",
                "c  Rename",
                "Esc  Exit",
            ],
        ),
        "tab" => (
            "TAB",
            &[
                "h/l  Switch",
                "n  New",
                "x  Close",
                "r  Rename",
                "1-9  Go to",
                "b  Break Pane",
                "Tab  Recent",
                "Esc  Exit",
            ],
        ),
        "resize" => (
            "RESIZE",
            &["h/j/k/l  Resize", "+/-  Adjust", "b  Balance", "Esc  Exit"],
        ),
        "move" => ("MOVE", &["h/j/k/l  Move Pane", "n/p  Cycle", "Esc  Exit"]),
        "scroll" => (
            "SCROLL",
            &["j/k  Page", "s  Search", "e  Copy Mode", "Esc  Exit"],
        ),
        "session" => (
            "SESSION",
            &[
                "d  Detach",
                "w  Switch",
                "n  New",
                "r  Rename",
                "p  Palette",
                "g  Go to",
                "Esc  Exit",
            ],
        ),
        _ => return None,
    })
}

fn bind(keys: &[&str], action: &str, args: Value, mode: Option<&str>) -> KeyBinding {
    let mut entry = KeyBinding::new(action, keys.iter().copied());
    entry.args = args;
    entry.mode = mode.map(str::to_owned);
    entry
}

fn tmux_bindings() -> Vec<KeyBinding> {
    const P: &str = "ctrl+b";
    let mut out = Vec::new();
    let mut add = |key: &str, action: &str, args: Value| {
        out.push(bind(&[P, key], action, args, None));
    };

    // Send literal prefix key to the active terminal.
    add("ctrl+b", "pane.send_key", json!({"key": "ctrl+b"}));

    // Windows (Rex tabs)
    add("c", "client.tab.new", Value::Null);
    add("n", "client.tab.next", Value::Null);
    add("p", "client.tab.previous", Value::Null);
    add("l", "client.tab.recent.in_session", Value::Null);
    add(",", "client.tab.rename", Value::Null);
    add("shift+7", "client.tab.close", Value::Null); // &
    for digit in 1..=9 {
        add(
            &digit.to_string(),
            "client.tab.goto",
            json!({"index": digit}),
        );
    }
    add("0", "client.tab.goto", json!({"index": -1}));

    // Panes: split, focus, swap, resize, zoom, break, close
    add("shift+5", "pane.split.right", Value::Null); // %
    add("shift+'", "pane.split.down", Value::Null); // "
    add("left", "pane.focus.left", Value::Null);
    add("right", "pane.focus.right", Value::Null);
    add("up", "pane.focus.up", Value::Null);
    add("down", "pane.focus.down", Value::Null);
    add("o", "pane.focus_next", Value::Null);
    add(";", "pane.focus_recent.in_tab", Value::Null);
    add("z", "pane.zoom", Value::Null);
    add("x", "pane.close", Value::Null);
    add("shift+1", "pane.move_to_new_tab", Value::Null); // !
    add("space", "pane.balance", Value::Null);
    add("shift+[", "pane.move.left", Value::Null); // {
    add("shift+]", "pane.move.right", Value::Null); // }
    for (dir, key_small, key_large) in [
        ("left", "ctrl+left", "alt+left"),
        ("right", "ctrl+right", "alt+right"),
        ("up", "ctrl+up", "alt+up"),
        ("down", "ctrl+down", "alt+down"),
    ] {
        add(
            key_small,
            "pane.resize",
            json!({"direction": dir, "amount": 5}),
        );
        add(
            key_large,
            "pane.resize",
            json!({"direction": dir, "amount": 15}),
        );
    }

    // Copy mode, paste, command prompt
    add("[", "pane.copy_mode.enter", Value::Null);
    add("]", "pane.paste", Value::Null);
    add("shift+;", "client.palette.toggle", Value::Null); // :

    // Sessions
    add("s", "session.switch", Value::Null);
    add("w", "pane.go_to", Value::Null);
    add("shift+4", "session.rename", Value::Null); // $
    add("shift+9", "session.previous", Value::Null); // (
    add("shift+0", "session.next", Value::Null); // )
    add("shift+l", "session.recent", Value::Null); // L
    add("d", "client.window.close", Value::Null);

    out
}

fn zellij_bindings() -> Vec<KeyBinding> {
    let mut out = Vec::new();
    let mut root = |key: &str, action: &str, args: Value| {
        out.push(bind(&[key], action, args, None));
    };

    // Root mode triggers
    root(
        "ctrl+g",
        "client.mode.enter",
        json!({"name": ZELLIJ_LOCKED, "replace": true}),
    );
    for &(mode, trigger) in ZELLIJ_MODES {
        root(
            trigger,
            "client.mode.enter",
            json!({"name": mode, "replace": true}),
        );
    }
    root("ctrl+q", "client.window.close", Value::Null);

    // Direct Alt quick-navigation shortcuts (Normal mode)
    root("alt+n", "pane.split.auto", Value::Null);
    // Toggle floating panes: create one when none exist, otherwise hide/show.
    root("alt+f", "pane.new_floating", Value::Null);
    root("alt+f", "pane.minimize_all_floating", Value::Null);
    root("alt+h", "pane.focus.left", Value::Null);
    root("alt+j", "pane.focus.down", Value::Null);
    root("alt+k", "pane.focus.up", Value::Null);
    root("alt+l", "pane.focus.right", Value::Null);
    root("alt+left", "pane.focus.left", Value::Null);
    root("alt+down", "pane.focus.down", Value::Null);
    root("alt+up", "pane.focus.up", Value::Null);
    root("alt+right", "pane.focus.right", Value::Null);
    root("alt+i", "client.tab.move.backward", Value::Null);
    root("alt+o", "client.tab.move.forward", Value::Null);
    root(
        "alt+=",
        "pane.resize",
        json!({"direction": "right", "amount": 5}),
    );
    root(
        "alt+shift+=",
        "pane.resize",
        json!({"direction": "right", "amount": 5}),
    );
    root(
        "alt+-",
        "pane.resize",
        json!({"direction": "left", "amount": 5}),
    );
    root("alt+p", "pane.focus_next", Value::Null);

    let mut in_mode = |mode: &str, key: &str, action: &str, args: Value| {
        out.push(bind(&[key], action, args, Some(mode)));
    };

    // Locked mode: only Ctrl+g unlocks; everything else passes straight to the PTY.
    in_mode(ZELLIJ_LOCKED, "ctrl+g", "client.mode.exit_all", Value::Null);

    // Shared exit & direct mode-switch keys in every action mode.
    for &(mode, own_trigger) in ZELLIJ_MODES {
        for exit_key in ["esc", "enter", "space", own_trigger] {
            in_mode(mode, exit_key, "client.mode.exit_all", Value::Null);
        }
        in_mode(
            mode,
            "ctrl+g",
            "client.mode.enter",
            json!({"name": ZELLIJ_LOCKED, "replace": true}),
        );
        for &(other, trigger) in ZELLIJ_MODES {
            if other != mode {
                in_mode(
                    mode,
                    trigger,
                    "client.mode.enter",
                    json!({"name": other, "replace": true}),
                );
            }
        }
        in_mode(mode, "ctrl+q", "client.window.close", Value::Null);
    }

    // Pane mode (Ctrl+p)
    for (keys, action) in [
        (&["h", "left"][..], "pane.focus.left"),
        (&["j", "down"], "pane.focus.down"),
        (&["k", "up"], "pane.focus.up"),
        (&["l", "right"], "pane.focus.right"),
        (&["p"], "pane.focus_next"),
        (&["n"], "pane.split.auto"),
        (&["d"], "pane.split.down"),
        (&["r"], "pane.split.right"),
        (&["x"], "pane.close"),
        (&["f"], "pane.zoom"),
        (&["e"], "pane.float"),
        (&["c"], "pane.rename"),
        (&["z"], "client.pane_header.reveal"),
    ] {
        for key in keys {
            in_mode("pane", key, action, Value::Null);
        }
    }
    in_mode("pane", "w", "pane.new_floating", Value::Null);
    in_mode("pane", "w", "pane.minimize_all_floating", Value::Null);

    // Tab mode (Ctrl+t)
    for (keys, action) in [
        (&["h", "left", "k", "up"][..], "client.tab.previous"),
        (&["l", "right", "j", "down"], "client.tab.next"),
        (&["tab"], "client.tab.recent.in_session"),
        (&["n"], "client.tab.new"),
        (&["x"], "client.tab.close"),
        (&["r"], "client.tab.rename"),
        (&["b"], "pane.move_to_new_tab"),
        (&["[", "]"], "pane.move_to_tab"),
    ] {
        for key in keys {
            in_mode("tab", key, action, Value::Null);
        }
    }
    for digit in 1..=9 {
        in_mode(
            "tab",
            &digit.to_string(),
            "client.tab.goto",
            json!({"index": digit}),
        );
    }

    // Resize mode (Ctrl+n)
    for (keys, dir) in [
        (&["h", "left", "shift+l", "-"][..], "left"),
        (&["j", "down", "shift+k"], "down"),
        (&["k", "up", "shift+j"], "up"),
        (&["l", "right", "shift+h", "=", "shift+="], "right"),
    ] {
        for key in keys {
            in_mode(
                "resize",
                key,
                "pane.resize",
                json!({"direction": dir, "amount": 5}),
            );
        }
    }
    in_mode("resize", "b", "pane.balance", Value::Null);

    // Move mode (Ctrl+h)
    for (keys, action) in [
        (&["h", "left", "p"][..], "pane.move.left"),
        (&["j", "down"], "pane.move.down"),
        (&["k", "up"], "pane.move.up"),
        (&["l", "right", "n", "tab"], "pane.move.right"),
    ] {
        for key in keys {
            in_mode("move", key, action, Value::Null);
        }
    }

    // Scroll mode (Ctrl+s)
    for key in ["j", "down", "d", "ctrl+f", "pagedown", "right", "l"] {
        in_mode("scroll", key, "client.scroll.page_down", Value::Null);
    }
    for key in ["k", "up", "u", "ctrl+b", "pageup", "left", "h"] {
        in_mode("scroll", key, "client.scroll.page_up", Value::Null);
    }
    for key in ["s", "/"] {
        in_mode("scroll", key, "client.find.open", Value::Null);
    }
    for key in ["e", "v"] {
        in_mode("scroll", key, "pane.copy_mode.enter", Value::Null);
    }
    in_mode("scroll", "ctrl+c", "client.mode.exit_all", Value::Null);

    // Session mode (Ctrl+o)
    for (key, action) in [
        ("d", "client.window.close"),
        ("w", "session.switch"),
        ("n", "session.new"),
        ("r", "session.rename"),
        ("p", "client.palette.toggle"),
        ("g", "pane.go_to"),
    ] {
        in_mode("session", key, action, Value::Null);
    }

    out
}
