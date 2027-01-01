//! Resolve the workspace's server-merged Rex shortcuts before terminal input.

use crate::{
    config::preferences::KeybindPreset,
    terminal::terminal_pane::input::{event_key_code, nonprinting_key, us_base},
};
use gpui::{KeyDownEvent, Keystroke, Modifiers};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::Arc,
};
mod commands;
mod presets;
type ActionEntry = (&'static str, &'static str, &'static [&'static str]);

fn catalog() -> impl Iterator<Item = ActionEntry> {
    ACTIONS
        .iter()
        .chain(commands::COMMANDS)
        .copied()
        .chain(crate::settings::options::all().map(|s| (s.id, s.title, &[][..])))
        .chain(
            crate::config::preferences::controls::all().map(|s| (s.spec.id, s.spec.title, &[][..])),
        )
        .chain(
            crate::workspace::workspace_ui::settings_actions::ACTIONS
                .iter()
                .copied()
                .chain(crate::workspace::workspace_ui::config_actions::catalog())
                .chain(
                    crate::config::agent_skills::ACTIONS
                        .iter()
                        .map(|(id, title, _)| (*id, *title)),
                )
                .chain(
                    crate::workspace::workspace_ui::preference_documents::ACTIONS
                        .iter()
                        .copied(),
                )
                .map(|(name, title)| (name, title, &[][..])),
        )
}

// Later defaults win when two actions share a key. In particular, closing a pane
// takes precedence over the contextual tab/window close when a pane can close.
const ACTIONS: &[(&str, &str, &[&str])] = &[
    ("client.window.new", "New Window", &["cmd+n"]),
    (
        "rexorz.quick_scratchpad.toggle",
        "Toggle Quick Scratchpad",
        &["ctrl+shift+[Backquote]"],
    ),
    ("client.window.close", "Close Window", &["shift+cmd+w"]),
    (
        "client.window.fullscreen.toggle",
        "Toggle Full Screen",
        &["ctrl+cmd+f"],
    ),
    ("client.close", "Close", &["cmd+w"]),
    ("client.settings", "Settings…", &["cmd+,"]),
    ("client.diagnostics", "Rexorz Diagnostics", &["shift+cmd+,"]),
    ("client.version.copy", "Copy Version Info", &[]),
    ("client.debug.copy", "Copy Debug Info", &[]),
    ("client.notice.dismiss", "Dismiss Notice", &["shift+cmd+."]),
    ("client.shortcuts.copy_as_lua", "Copy Shortcuts as Lua", &[]),
    ("client.config.copy_path", "Copy Config File Path", &[]),
    ("client.config.reload", "Reload Config", &[]),
    (
        "client.palette.toggle",
        "Command Palette…",
        &["shift+cmd+p"],
    ),
    ("session.new", "New Session", &["shift+cmd+n"]),
    ("session.switch", "Change Session…", &["cmd+k"]),
    ("session.select", "Go to Session", &[]),
    ("rexorz.target.goto", "Go to Rex Target…", &[]),
    ("session.next", "Next Session", &[]),
    ("session.previous", "Previous Session", &[]),
    ("session.back", "Go Back One Session", &[]),
    ("session.recent", "Go to Recent Session", &[]),
    ("session.rename", "Rename Session", &[]),
    ("session.refresh", "Refresh Sessions", &["cmd+r"]),
    ("client.host.switch", "Switch Host", &[]),
    ("client.host.add", "Add Remote Host…", &[]),
    ("client.host.edit", "Edit Host…", &[]),
    ("client.host.move_up", "Move Host Up", &[]),
    ("client.host.move_down", "Move Host Down", &[]),
    ("client.host.remove", "Remove Host…", &[]),
    ("client.tab.new", "New Tab", &["cmd+t"]),
    ("client.tab.close", "Close Tab", &["alt+cmd+w"]),
    ("client.tab.rename", "Rename Tab", &[]),
    ("client.tab.move", "Move Tab", &[]),
    (
        "client.tab.move.backward",
        "Move Tab Backward",
        &["ctrl+shift+pageup"],
    ),
    (
        "client.tab.move.forward",
        "Move Tab Forward",
        &["ctrl+shift+pagedown"],
    ),
    ("client.tab.close_others", "Close Other Tabs", &[]),
    (
        "client.tab.next",
        "Show Next Tab",
        &["ctrl+tab", "shift+cmd+]"],
    ),
    (
        "client.tab.previous",
        "Show Previous Tab",
        &["ctrl+shift+tab", "shift+cmd+["],
    ),
    ("client.tab.goto", "Go to Tab", &[]),
    ("client.tab.back", "Go Back One Tab", &[]),
    (
        "client.tab.back.in_session",
        "Go Back One Tab in Session",
        &[],
    ),
    ("client.tab.recent", "Go to Recent Tab", &[]),
    (
        "client.tab.recent.in_session",
        "Go to Recent Tab in Session",
        &["cmd+'"],
    ),
    ("pane.focus_back", "Go Back One Pane", &[]),
    ("pane.focus_back.in_tab", "Go Back One Pane in Tab", &[]),
    (
        "pane.focus_back.in_session",
        "Go Back One Pane in Session",
        &[],
    ),
    ("pane.focus_recent", "Go to Recent Pane", &[]),
    (
        "pane.focus_recent.in_tab",
        "Go to Recent Pane in Tab",
        &["cmd+;"],
    ),
    ("pane.split", "Split Pane", &[]),
    ("pane.split.left", "Split Pane Left", &["shift+cmd+left"]),
    (
        "pane.split.right",
        "Split Pane Right",
        &["cmd+d", "shift+cmd+right"],
    ),
    ("pane.split.up", "Split Pane Up", &["shift+cmd+up"]),
    (
        "pane.split.down",
        "Split Pane Down",
        &["shift+cmd+d", "shift+cmd+down"],
    ),
    ("pane.split.auto", "Split Pane Best Fit", &["cmd+enter"]),
    ("pane.focus", "Focus Pane", &[]),
    ("pane.focus.left", "Focus Pane Left", &["alt+cmd+left"]),
    ("pane.focus.right", "Focus Pane Right", &["alt+cmd+right"]),
    ("pane.focus.up", "Focus Pane Up", &["alt+cmd+up"]),
    ("pane.focus.down", "Focus Pane Down", &["alt+cmd+down"]),
    ("pane.focus_next", "Focus Next Pane", &["cmd+]"]),
    ("pane.focus_previous", "Focus Previous Pane", &["cmd+["]),
    ("pane.zoom", "Zoom Pane", &["shift+cmd+enter"]),
    ("pane.float", "Float Pane", &["alt+cmd+enter"]),
    ("pane.new_floating", "New Floating Pane", &[]),
    ("rexorz.layer.lower", "Send Floating Layer to Back", &[]),
    ("rexorz.layer.close", "Close Floating Layer…", &[]),
    (
        "pane.minimize_floating",
        "Minimize Floating Window",
        &["alt+cmd+m"],
    ),
    (
        "pane.minimize_all_floating",
        "Minimize Floating Windows",
        &["alt+shift+cmd+enter"],
    ),
    ("pane.move", "Move Pane", &[]),
    ("pane.move.left", "Move Pane Left", &["alt+shift+cmd+left"]),
    (
        "pane.move.right",
        "Move Pane Right",
        &["alt+shift+cmd+right"],
    ),
    ("pane.move.up", "Move Pane Up", &["alt+shift+cmd+up"]),
    ("pane.move.down", "Move Pane Down", &["alt+shift+cmd+down"]),
    ("pane.resize", "Resize Pane", &[]),
    ("pane.close", "Close Pane", &["cmd+w"]),
    ("pane.close_others", "Close Other Panes", &[]),
    ("pane.balance", "Balance Splits", &[]),
    ("pane.move_to_new_tab", "Move Pane to New Tab", &[]),
    ("pane.move_to_tab", "Move Pane to Tab…", &[]),
    ("pane.send_key", "Send Key", &[]),
    (
        "client.prompt.previous",
        "Jump to Previous Prompt",
        &["cmd+up"],
    ),
    ("client.prompt.next", "Jump to Next Prompt", &["cmd+down"]),
    ("pane.rename", "Rename Pane", &[]),
    (
        "pane.copy",
        "Copy from Pane",
        &["cmd+c", "ctrl+c", "ctrl+shift+c"],
    ),
    ("pane.copy_id", "Copy Block ID", &[]),
    ("pane.select_all", "Select All in Pane", &[]),
    ("pane.copy_mode.enter", "Enter Copy Mode", &["shift+cmd+c"]),
    ("pane.copy_mode.exit", "Exit Copy Mode", &[]),
    ("pane.copy_mode.move", "Move Copy Mode Cursor", &[]),
    ("pane.copy_mode.select", "Select in Copy Mode", &[]),
    (
        "pane.copy_mode.swap_ends",
        "Swap Copy Mode Selection Ends",
        &[],
    ),
    ("pane.copy_mode.yank", "Yank Copy Mode Selection", &[]),
    (
        "pane.copy_mode.copy_to_line_end",
        "Yank to End of Line in Copy Mode",
        &[],
    ),
    ("pane.copy_mode.search", "Search in Copy Mode", &[]),
    (
        "pane.copy_mode.search_again",
        "Repeat Copy Mode Search",
        &[],
    ),
    ("pane.copy_mode.find", "Find Character in Copy Mode", &[]),
    (
        "pane.copy_mode.find_again",
        "Repeat Copy Mode Character Find",
        &[],
    ),
    ("pane.copy_mode.count", "Type Copy Mode Count", &[]),
    (
        "pane.copy_mode.open_link",
        "Open Link at Copy Mode Cursor",
        &[],
    ),
    (
        "pane.copy_mode.preview_link",
        "Preview Link at Copy Mode Cursor",
        &[],
    ),
    (
        "pane.paste",
        "Paste into Pane",
        &["cmd+v", "ctrl+v", "ctrl+shift+v"],
    ),
    ("client.find.open", "Find…", &["cmd+f"]),
    ("client.find.next", "Find Next", &["cmd+g"]),
    ("client.find.previous", "Find Previous", &["shift+cmd+g"]),
    ("client.scroll.page_up", "Scroll Page Up", &[]),
    ("client.scroll.page_down", "Scroll Page Down", &[]),
    (
        "client.scroll.top",
        "Scroll to Top",
        &[if cfg!(target_os = "macos") {
            "cmd+home"
        } else {
            "ctrl+shift+home"
        }],
    ),
    (
        "client.scroll.bottom",
        "Scroll to Bottom",
        &[if cfg!(target_os = "macos") {
            "cmd+end"
        } else {
            "ctrl+shift+end"
        }],
    ),
    ("client.scroll.lines", "Scroll by Lines", &[]),
    ("client.scroll.pages", "Scroll by Pages", &[]),
    ("client.sidebar.toggle", "Toggle Sidebar", &["cmd+/"]),
    (
        "client.tab_style.toggle",
        "Toggle Toolbar Layout",
        &["shift+cmd+s"],
    ),
    (
        "client.font.increase",
        "Increase Font Size",
        &["shift+cmd+=", "cmd+="],
    ),
    ("client.font.decrease", "Decrease Font Size", &["cmd+-"]),
    ("client.font.reset", "Reset Font Size", &["cmd+[Digit0]"]),
    ("client.zoom.in", "Zoom In", &[]),
    ("client.zoom.out", "Zoom Out", &[]),
    ("client.zoom.reset", "Reset Zoom", &[]),
    ("client.theme.change", "Change Theme…", &[]),
    (
        "client.appearance.switch_mode",
        "Switch Appearance Mode",
        &[],
    ),
    ("client.mode.enter", "Enter Mode", &[]),
    ("client.mode.exit", "Exit Mode", &[]),
    ("client.mode.exit_all", "Exit All Modes", &[]),
    ("client.key.forward", "Send Key to Server", &[]),
];

pub(crate) fn action_title(name: &str) -> Option<&'static str> {
    catalog()
        .find(|(id, _, _)| *id == name)
        .map(|(_, title, _)| title)
}

pub(crate) fn declares_client_action(name: &str) -> bool {
    action_title(name).is_some()
}

/// Actions requiring a key event, a specific argument, or an active copy-mode
/// binding have separate entry points. All other titles come from the same
/// catalog Rex advertises, including settings and commands with their own picker.
pub(crate) fn palette_commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    catalog().filter_map(|(id, title, _)| {
        let binding_only = matches!(
            id,
            "session.select"
                | crate::config::custom_actions::ACTION
                | "client.url.open"
                | crate::config::theme::SET_COLOR
                | "client.tab.goto"
                | "client.tab.move"
                | "pane.split"
                | "pane.focus"
                | "pane.move"
                | "pane.resize"
                | "client.key.forward"
                | "client.key_hints.show"
                | "client.list.next"
                | "client.list.previous"
                | "client.palette.toggle"
        ) || crate::workspace::workspace_ui::settings_actions::automation_action(
            id,
        ) || id.starts_with("client.mode.")
            || (id.starts_with("pane.copy_mode.") && id != "pane.copy_mode.enter");
        (!binding_only).then_some((id, title))
    })
}

pub(crate) fn default_keymap_request() -> Value {
    keymap_request(KeybindPreset::Default)
}

pub(crate) fn keymap_defaults(preset: KeybindPreset) -> Value {
    let mut bindings = Vec::new();
    for (name, _, shortcuts) in catalog() {
        for key in shortcuts {
            bindings.push(json!({"keys": [key], "action": name}));
        }
    }
    for digit in 1..=9 {
        let index = if digit == 9 { -1 } else { digit };
        bindings.push(json!({
            "keys": [format!("cmd+[Digit{digit}]")],
            "action": "client.tab.goto",
            "args": {"index": index},
        }));
    }
    for (shortcut, key) in [
        ("cmd+backspace", "ctrl+u"),
        ("cmd+left", "ctrl+a"),
        ("cmd+right", "ctrl+e"),
        ("alt+left", "alt+b"),
        ("alt+right", "alt+f"),
    ] {
        bindings.push(json!({"keys":[shortcut],"action":"pane.send_key","args":{"key":key}}));
    }
    bindings.extend(copy_bindings());
    let mut layers = vec![json!({
        "name": "default",
        "bindings": bindings,
        "modes": [{"name": COPY_MODE, "exclusive": true}, {"name":"switcher"}, {"name":"palette"}, {"name":"activity"}],
    })];
    layers.extend(presets::extra_layers(preset));
    Value::Array(layers)
}

pub(crate) fn keymap_request(preset: KeybindPreset) -> Value {
    let mut actions = Vec::new();
    for (name, title, _) in catalog() {
        let mut action = json!({"name": name, "kind": "client", "title": title});
        let schema = match name {
            crate::config::custom_actions::ACTION => Some((
                json!({
                    "id":{"type":"string"}, "title":{"type":"string"}, "label":{"type":["string","null"]},
                    "placement":{"type":"object"}, "command":{"type":"array","items":{"type":"string"}},
                    "shell":{"type":"string"}, "cwd":{}, "capture":{"type":"string"}, "template":{"type":["string","null"]},
                    "target":{}, "paste_mode":{"type":"string"}, "submit":{"type":"boolean"},
                    "trim_trailing_newline":{"type":"boolean"}, "on_nonzero_exit":{"type":"string"}
                }),
                vec!["id"],
            )),
            "rexorz.block.split" => Some((
                json!({"flavor":{"type":"string"},"options":{"type":"object"}}),
                vec!["flavor"],
            )),
            "client.tab.new.shell" => {
                Some((json!({"shell":{"type":"string","minLength":1}}), vec![]))
            }
            "client.url.open" => Some((
                json!({
                    "url": {"type": "string", "minLength": 1},
                    "forward": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["host", "port"],
                        "properties": {
                            "host": {"type": "string", "minLength": 1},
                            "port": {"type": "integer", "minimum": 1, "maximum": 65535}
                        }
                    }
                }),
                vec!["url"],
            )),
            "pane.send_key" => Some((json!({"key":{"type":"string","minLength":1}}), vec!["key"])),
            "client.scratchpad.toggle" => {
                Some((json!({"name":{"type":"string","minLength":1}}), vec![]))
            }
            crate::config::theme::SET_COLOR => {
                action["description"] = json!(
                    "Edit one terminal or application color in the active theme. Bundled themes are copied. The current appearance mode is preserved. To create a complete named theme, use client.theme.import."
                );
                Some((
                    json!({
                        "slot": {
                            "type": ["string", "integer"],
                            "description": "foreground, background, cursor, cursor_text, selection_foreground, selection_background, a palette index (0–255), or application_background, application_panel, application_field, application_text, application_muted, application_line, application_selected, application_hover, application_accent.",
                            "minimum": 0, "maximum": 255
                        },
                        "color": {"type":"string","description":"RGB hex color, for example #FF69B4.","pattern":"^#?[0-9a-fA-F]{6}$"}
                    }),
                    vec!["slot", "color"],
                ))
            }
            "pane.go_to_directory" | "pane.insert_path" | "pane.download" => {
                Some((json!({"path":{"type":"string","minLength":1}}), vec![]))
            }
            "pane.insert_file" | "pane.insert_photo" => Some((
                json!({"paths":{"type":"array","minItems":1,"items":{"type":"string"}}}),
                vec![],
            )),
            "session.new" | "session.new.with_layout" => {
                Some((json!({"layout":{"type":"string","minLength":1}}), vec![]))
            }
            "session.layout.save_current" => Some((
                json!({"name":{"type":"string","minLength":1},"include_cwd":{"type":"boolean"}}),
                vec![],
            )),
            "session.new.on_host" => Some((
                json!({"host":{"type":"string"},"local":{"type":"boolean"},"layout":{"type":"string","minLength":1}}),
                vec![],
            )),
            "client.host.switch" | "client.host.connect" | "client.host.open_in_new_window" => {
                Some((
                    json!({"host":{"type":"string"},"local":{"type":"boolean"},"read_only":{"type":"boolean"}}),
                    vec![],
                ))
            }
            "pane.split.on_host" => Some((
                json!({"host":{"type":"string"},"direction":{"type":"string","enum":["left","right","up","down"]}}),
                vec![],
            )),
            "client.host.disconnect" => Some((json!({"host":{"type":"string"}}), vec![])),
            "client.host.forward_port" => Some((
                json!({"target":{"type":"string"},"local_port":{"type":"integer","minimum":0,"maximum":65535},"close":{"type":"string"}}),
                vec![],
            )),
            "client.tab.move" => Some((
                json!({"direction":{"type":"string","enum":["backward","forward"]}}),
                vec!["direction"],
            )),
            "client.tab.move_to_session" => Some((
                json!({"session_id":{"type":"string"},"window_id":{"type":"string"},"to_session_id":{"type":"string"}}),
                vec![],
            )),
            "client.tab.goto" => Some((json!({"index":{"type":"integer"}}), vec!["index"])),
            "pane.move" => Some((
                json!({"direction":{"type":"string","enum":["left","right","up","down"]},"wrap":{"type":"boolean"}}),
                vec!["direction"],
            )),
            "pane.resize" => Some((
                json!({"direction":{"type":"string","enum":["left","right","up","down"]},"amount":{"type":"number"}}),
                vec!["direction"],
            )),
            "session.select" => Some((json!({"session_id":{"type":"string"}}), vec!["session_id"])),
            "pane.focus" | "pane.split" => Some((
                json!({"direction":{"type":"string","enum":["left","right","up","down"]}}),
                vec!["direction"],
            )),
            "client.mode.enter" => Some((
                json!({"name":{"type":"string"},"once":{"type":"boolean"},"replace":{"type":"boolean"}}),
                vec!["name"],
            )),
            "client.scroll.lines" => Some((
                json!({"count":{"type":"integer","description":"Rows to scroll. Negative counts scroll toward older output."}}),
                vec!["count"],
            )),
            "client.scroll.pages" => Some((
                json!({"count":{"type":"number","description":"Pages to scroll. Fractions are allowed and negative counts scroll toward older output."}}),
                vec!["count"],
            )),
            "pane.copy_mode.move" => Some((
                json!({"motion":{"type":"string"},"count":{"type":"integer","minimum":1},"extend":{"type":"boolean"}}),
                vec!["motion"],
            )),
            "pane.copy_mode.select" => Some((
                json!({"mode":{"type":"string","enum":["char","line","block"]}}),
                vec!["mode"],
            )),
            "pane.copy_mode.search" | "pane.copy_mode.find" => Some((
                json!({"direction":{"type":"string","enum":["forward","backward"]},"till":{"type":"boolean"}}),
                vec!["direction"],
            )),
            "pane.copy_mode.search_again" | "pane.copy_mode.find_again" => Some((
                json!({"direction":{"type":"string","enum":["same","opposite"]}}),
                vec![],
            )),
            "pane.copy_mode.count" => Some((
                json!({"digit":{"type":"integer","minimum":0,"maximum":9}}),
                vec!["digit"],
            )),
            _ => None,
        };
        if let Some((properties, required)) = schema {
            action["args"] = json!({"type":"object","properties":properties,"required":required});
        } else if name == "client.theme.import" {
            action["description"] = json!(
                "Create and apply a complete named Rexorz theme in one call. The saved theme includes terminal colors, application colors, focus ring, glass and background opacity. Use args.examples for a complete appearance. The result confirms saved colors, appearance and settings."
            );
            action["args"] = theme_import_schema();
        } else if let Some(spec) = crate::settings::options::find(name).or_else(|| {
            crate::config::preferences::controls::find(name).map(|setting| &setting.spec)
        }) {
            action["args"] = spec.schema();
            action["description"] = json!(spec.action_description());
        } else if let Some(schema) = crate::workspace::workspace_ui::settings_actions::schema(name)
            .or_else(|| crate::workspace::workspace_ui::config_actions::config_action_schema(name))
            .or_else(|| {
                crate::workspace::workspace_ui::preference_documents::document_action_schema(name)
            })
        {
            action["args"] = schema;
        } else if let Some(schema) = crate::workspace::workspace_ui::updates::update_schema(name) {
            action["args"] = schema;
        }
        actions.push(action);
    }
    json!({"actions": actions, "defaults": keymap_defaults(preset)})
}

fn theme_import_schema() -> Value {
    let rgb = json!({"type":"string","pattern":"^#?[0-9a-fA-F]{6}$"});
    #[expect(
        clippy::expect_used,
        reason = "The appearance settings catalog defines this ID"
    )]
    let border = crate::settings::options::find(crate::settings::options::appearance::BORDER_COLOR)
        .expect("pane border color setting")
        .schema()["properties"]["value"]
        .clone();
    json!({
        "type": "object",
        "description": "Adapt examples[0] and pass the JSON to rex -C <client> do client.theme.import --args '<JSON>'. For a whole-app theme, include the interface palette and materials as well as terminal colors. Named themes retain this appearance when selected again. The result confirms saved colors, application palette, resolved focus-ring color, opacity, appearance mode and active status. The client selects the dark or light slot from background/foreground brightness and preserves Auto.",
        "additionalProperties": false,
        "oneOf": [
            {"maxProperties": 0},
            {"required": ["path"], "not":{"anyOf":[{"required":["name"]},{"required":["colors"]}]}},
            {"required": ["name", "colors"], "not":{"required":["path"]}}
        ],
        "properties": {
            "path": {"type":"string","minLength":1,"description":"Path on the Rexorz client machine. An empty argument object opens its file picker."},
            "name": {"type":"string","pattern":"\\S","description":"Display name in Settings > Themes."},
            "interface": {
                "type":"object","additionalProperties":false,
                "description":"Application appearance saved with this named theme. Choose a coordinated sidebar, toolbar, tabs, settings and controls palette, plus materials and focus ring.",
                "properties":{
                    "tint":{"type":"boolean","description":"Use terminal theme colors in the sidebar and toolbar."},
                    "style":{"type":"string","enum":["glass","classic"],"description":"Classic uses flat, opaque backgrounds. Glass uses the selected opacity and optional blur."},
                    "blur":{"type":"boolean","description":"Request native background blur in Glass style when the display supports it. Strength is controlled by the desktop. The reply reports requested, supported and effective blur."},
                    "window_opacity":{"type":"integer","minimum":0,"maximum":100,"description":"Glass application background opacity in percent. Text and controls keep their opacity."},
                    "pane_opacity":{"type":"integer","minimum":0,"maximum":100,"description":"Glass terminal background and padding opacity, including backgrounds painted by programs. Text, cursor and selection highlights remain opaque."},
                    "colors":{
                        "type":"object","additionalProperties":false,
                        "required":["background","panel","field","text","muted","line","selected","hover","accent"],
                        "properties":{
                            "background":rgb,"panel":rgb,"field":rgb,"text":rgb,"muted":rgb,
                            "line":rgb,"selected":rgb,"hover":rgb,"accent":rgb
                        },
                        "description":"Shared UI colors for the workspace and Settings. panel colors the sidebar and toolbar, field colors tabs and inputs, and accent colors controls and the accent focus ring."
                    },
                    "active_pane_border":{
                        "description":"Use accent to follow the application's accent color. A palette name selects that ANSI entry. off disables the ring.",
                        "anyOf":[border,{"const":"off"}]
                    }
                }
            },
            "colors": {
                "type":"object","required":["background","foreground"],"additionalProperties":false,
                "description":"Choose readable foreground/background, cursor/text and selection/text pairs. Omitted cursor and selection colors use the foreground and background.",
                "properties": {
                    "background":rgb, "foreground":rgb, "cursor":rgb, "cursor_text":rgb,
                    "selection_background":rgb, "selection_foreground":rgb,
                    "palette":{
                        "type":"array","maxItems":256,"items":rgb,
                        "description":"Supply ANSI black, red, green, yellow, blue, magenta, cyan and white, then their bright variants. Entries 16–255 are optional and use the extended-palette setting. Omitted entries use terminal defaults."
                    }
                }
            }
        },
        "examples": [{
            "name":"Rose Glass",
            "colors":{
                "background":"#1B0C17","foreground":"#FFE6F2","cursor":"#F26BB9","cursor_text":"#1B0C17",
                "selection_background":"#68304F","selection_foreground":"#FFF7FC",
                "palette":[
                    "#24101C","#E0218A","#8BCF8B","#F4C95D","#69B7FF","#F26BB9","#64D8D2","#F8D8E8",
                    "#75435E","#FF5C9D","#B3E6A3","#FFE08A","#9CD3FF","#FF9DCE","#9BF0E7","#FFF7FC"
                ]
            },
            "interface":{
                "tint":true,"active_pane_border":"accent","style":"glass","blur":true,
                "window_opacity":90,"pane_opacity":85,
                "colors":{
                    "background":"#1B0C17","panel":"#2B1324","field":"#371A30",
                    "text":"#FFE6F2","muted":"#C9A3BC","line":"#68304F",
                    "selected":"#68304F","hover":"#46223D","accent":"#F26BB9"
                }
            }
        }]
    })
}

pub(crate) const COPY_MODE: &str = "copy_mode";

#[cfg(test)]
#[test]
fn advertised_actions_match_the_linux_column_in_the_mac_inventory() {
    let rows = include_str!("../../../../tests/fixtures/mac-parity.tsv");
    let mut documented = HashSet::new();
    let mut supported = HashSet::new();
    for row in rows.lines().skip(1) {
        let fields: Vec<_> = row.split('\t').collect();
        assert_eq!(fields.len(), 10, "{row}");
        if !matches!(fields[0], "action" | "linux-action") {
            continue;
        }
        let id = fields[3];
        assert!(documented.insert(id), "duplicate action {id}");
        assert!(
            matches!(
                fields[8],
                "layout"
                    | "terminal"
                    | "app-config"
                    | "appearance"
                    | "terminal-settings"
                    | "activity"
                    | "desktop"
                    | "hosts"
                    | "updates"
            ),
            "missing work package for {id}"
        );
        if fields[7] == "unavailable" {
            continue;
        }
        assert_eq!(fields[7], "registered", "unknown action status for {id}");
        supported.insert(id);
        let check = fields[9].split('#').next().unwrap();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(
            root.join(check).is_file(),
            "missing Linux check for {id}: {check}"
        );
    }
    let mut documented = supported;
    documented.insert("pane.download");
    documented.extend([
        crate::config::custom_actions::ACTION,
        "rexorz.settings.custom_actions",
        "client.host.open_in_new_window",
    ]);
    documented.insert(crate::settings::options::hosts::WARM_BACKGROUND_PANES);
    documented.insert(crate::settings::options::hosts::SUPERLOGICAL_NETWORKING);
    documented.insert("session.new.with_layout");
    documented.insert("session.layout.save_current");
    documented.insert("client.scratchpad.toggle");
    documented.insert("client.host.discover");
    documented.insert("client.host.listening_ports");
    documented.insert("client.browser.open");
    documented.insert("client.url.open");
    documented.insert("rexorz.browser.split");
    documented.insert("rexorz.block.split");
    documented.insert(crate::settings::options::appearance::SIDEBAR_STATE);
    documented.insert(crate::settings::options::appearance::UNDO_CLOSE_ENABLED);
    documented.insert(crate::settings::options::appearance::UNDO_CLOSE_SECONDS);
    documented.insert(crate::settings::options::general::AGENT_SKILL_ENABLED);
    documented.extend(
        crate::config::agent_skills::ACTIONS
            .iter()
            .map(|(id, _, _)| *id),
    );
    documented.extend(crate::config::preferences::controls::all().map(|setting| setting.spec.id));
    documented.extend(
        crate::workspace::workspace_ui::settings_actions::ACTIONS
            .iter()
            .chain(crate::workspace::workspace_ui::preference_documents::ACTIONS)
            .map(|(id, _)| *id),
    );
    documented.extend(crate::workspace::workspace_ui::config_actions::catalog().map(|(id, _)| id));
    let request = default_keymap_request();
    let actions = request["actions"].as_array().unwrap();
    let advertised: HashSet<_> = actions
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions.len(),
        advertised.len(),
        "duplicate action registration"
    );
    assert_eq!(advertised, documented);
}

fn copy_bindings() -> Vec<Value> {
    let mut result = Vec::new();
    let mut bind = |keys: &[&str], action: &str, args: Value| {
        for key in keys {
            let mut binding =
                json!({"mode":COPY_MODE,"keys":[key],"action":format!("pane.copy_mode.{action}")});
            if !args.is_null() {
                binding["args"] = args.clone();
            }
            result.push(binding);
        }
    };
    for (motion, keys) in [
        ("left", &["h", "left"][..]),
        ("right", &["l", "right"]),
        ("up", &["k", "up"]),
        ("down", &["j", "down"]),
        ("word_forward", &["w"]),
        ("word_backward", &["b"]),
        ("word_end", &["e"]),
        ("big_word_forward", &["shift+w"]),
        ("big_word_backward", &["shift+b"]),
        ("big_word_end", &["shift+e"]),
        ("line_start", &["0", "home"]),
        ("line_first_non_blank", &["shift+6"]),
        ("line_end", &["shift+4", "end"]),
        ("matching_bracket", &["shift+5"]),
        ("screen_top", &["shift+h"]),
        ("screen_middle", &["shift+m"]),
        ("screen_bottom", &["shift+l"]),
        ("half_page_up", &["ctrl+u"]),
        ("half_page_down", &["ctrl+d"]),
        ("page_up", &["ctrl+b", "pageup"]),
        ("page_down", &["ctrl+f", "pagedown"]),
        ("history_top", &["g"]),
        ("history_bottom", &["shift+g"]),
        ("paragraph_backward", &["shift+["]),
        ("paragraph_forward", &["shift+]"]),
    ] {
        bind(keys, "move", json!({"motion":motion}));
    }
    for (key, motion) in [
        ("shift+left", "left"),
        ("shift+right", "right"),
        ("shift+up", "up"),
        ("shift+down", "down"),
        ("shift+home", "line_start"),
        ("shift+end", "line_end"),
        ("shift+pageup", "page_up"),
        ("shift+pagedown", "page_down"),
        ("ctrl+shift+home", "history_top"),
        ("ctrl+shift+end", "history_bottom"),
    ] {
        bind(&[key], "move", json!({"motion":motion,"extend":true}));
    }
    for (key, mode) in [("v", "char"), ("shift+v", "line"), ("ctrl+v", "block")] {
        bind(&[key], "select", json!({"mode":mode}));
    }
    for (key, action, direction) in [
        ("/", "search", "forward"),
        ("shift+/", "search", "backward"),
        ("n", "search_again", "same"),
        ("shift+n", "search_again", "opposite"),
        (";", "find_again", "same"),
        (",", "find_again", "opposite"),
    ] {
        bind(&[key], action, json!({"direction":direction}));
    }
    for (key, dir, till) in [
        ("f", "forward", false),
        ("shift+f", "backward", false),
        ("t", "forward", true),
        ("shift+t", "backward", true),
    ] {
        bind(&[key], "find", json!({"direction":dir,"till":till}));
    }
    for (action, keys) in [
        ("exit", &["esc", "q"][..]),
        ("swap_ends", &["o"]),
        ("yank", &["y", "enter"]),
        ("copy_to_line_end", &["shift+d"]),
        ("open_link", &["ctrl+o"]),
        ("preview_link", &["ctrl+p"]),
    ] {
        bind(keys, action, Value::Null);
    }
    for digit in 0..=9 {
        bind(&[&digit.to_string()], "count", json!({"digit":digit}));
    }
    result
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chord {
    pub(crate) modifiers: Modifiers,
    pub(crate) key: String,
}

impl Chord {
    pub(crate) fn parse(mut key: &str) -> Self {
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
            modifiers,
            key: key.to_lowercase(),
        }
    }
}

fn modifier_labels(modifiers: Modifiers) -> impl Iterator<Item = &'static str> {
    [
        (modifiers.control, "Ctrl"),
        (modifiers.alt, "Alt"),
        (modifiers.shift, "Shift"),
        (modifiers.platform, "Super"),
    ]
    .into_iter()
    .filter_map(|(pressed, name)| pressed.then_some(name))
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for name in modifier_labels(self.modifiers) {
            write!(f, "{name}+")?;
        }
        let physical = self
            .key
            .strip_prefix('[')
            .and_then(|key| key.strip_suffix(']'));
        let key = physical.map_or(self.key.as_str(), |key| {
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
                    write!(f, "{}", first.to_uppercase())?;
                    return f.write_str(chars.as_str());
                }
                return Ok(());
            }
        };
        f.write_str(name)
    }
}

#[derive(Clone, Debug)]
struct Stroke {
    modifiers: Modifiers,
    logical: String,
    physical: String,
}

impl Stroke {
    fn new(event: &Keystroke, shift: bool, us: bool) -> Self {
        let mut modifiers = event.modifiers;
        modifiers.shift |= shift;
        let physical = event_key_code(event, us);
        let logical = match event.key.as_str() {
            _ if event.is_keypad => physical.clone(),
            "escape" => "esc".to_owned(),
            text if us && text.len() == 1 => us_base(char::from(text.as_bytes()[0])).to_string(),
            text => text.to_lowercase(),
        };
        Self {
            modifiers,
            logical,
            physical,
        }
    }

    fn matches(&self, chord: &Chord) -> bool {
        if self.modifiers != chord.modifiers {
            return false;
        }
        if let Some(key) = chord
            .key
            .strip_prefix('[')
            .and_then(|k| k.strip_suffix(']'))
        {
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
        logical == self.logical || (logical == self.physical && nonprinting_key(logical))
    }
}

#[derive(Debug)]
struct Binding {
    keys: Vec<Chord>,
    spelling: Vec<String>,
    action: String,
    args: Value,
    mode: Option<String>,
    source: Option<String>,
    block_type: Option<String>,
}

impl Binding {
    fn matches_block_key(&self, stroke: &Stroke, event: &Keystroke) -> bool {
        let [chord] = self.keys.as_slice() else {
            return false;
        };
        // Block bindings use the character as typed, including case and punctuation.
        // Named and physical keys still use the ordinary modifier rules.
        if chord.key.chars().count() != 1 {
            return stroke.matches(chord);
        }
        let Some(ch) = self.spelling[0].chars().next_back() else {
            return false;
        };
        let mods = stroke.modifiers;
        let mut expected = chord.modifiers;
        if let Some(text) = event.key_char.as_deref().filter(|s| !s.is_empty()) {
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
        mods == expected && (stroke.logical == chord.key || stroke.logical.chars().eq([base]))
    }
}

enum ShortcutLabel<'a> {
    Chords(&'a [Chord]),
    Block(&'a str),
}

pub(crate) struct CommandShortcuts<'a>(HashMap<(&'a str, &'a Value), ShortcutLabel<'a>>);

pub(super) fn shortcut_args(args: &Value) -> &Value {
    if args.as_object().is_some_and(serde_json::Map::is_empty) {
        &Value::Null
    } else {
        args
    }
}

impl CommandShortcuts<'_> {
    pub(crate) fn label(&self, action: &str, args: &Value) -> Option<String> {
        Some(match self.0.get(&(action, shortcut_args(args)))? {
            ShortcutLabel::Block(key) => {
                let chord = Chord::parse(key);
                // Ordinary chord labels capitalize letters. In a block, g and G differ.
                if chord.key.chars().count() == 1 && chord.key.starts_with(char::is_alphabetic) {
                    let mut labels: Vec<_> = modifier_labels(chord.modifiers).collect();
                    labels.push(key.rsplit('+').next()?);
                    labels.join("+")
                } else {
                    chord.to_string()
                }
            }
            ShortcutLabel::Chords(keys) => keys
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        })
    }
}

#[derive(Debug, Default, Deserialize)]
struct WireBinding {
    keys: Vec<String>,
    action: String,
    #[serde(default)]
    args: Value,
    mode: Option<String>,
    #[serde(default)]
    source: Option<String>,
    block_type: Option<String>,
}

#[derive(Default, Deserialize)]
struct KeyMode {
    name: String,
    #[serde(default)]
    exclusive: bool,
    blocked: Option<Vec<Vec<String>>>,
}

struct ActiveMode {
    name: String,
    once: bool,
    follows_copy: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Shortcut {
    Perform { action: String, args: Value },
    Forward { prefix: Vec<String> },
    ForwardCopy,
    Consumed,
}

#[derive(Default)]
pub(crate) struct WorkspaceKeymap {
    source: Option<Arc<Value>>,
    bindings: Vec<Binding>,
    modes: Vec<KeyMode>,
    active: Vec<ActiveMode>,
    repeating_actions: HashSet<String>,
    prefix: Vec<Stroke>,
    hint_due: Option<std::time::Instant>,
    force_hints: bool,
    held: HashSet<String>,
}

impl WorkspaceKeymap {
    pub(crate) fn command_shortcuts(&self) -> CommandShortcuts<'_> {
        let mut shortcuts = HashMap::new();
        for binding in self
            .bindings
            .iter()
            .filter(|binding| binding.mode.is_none() && binding.block_type.is_none())
        {
            shortcuts
                .entry((binding.action.as_str(), shortcut_args(&binding.args)))
                .or_insert(ShortcutLabel::Chords(&binding.keys));
        }
        // client.keymap includes this client's effective block keys, including defaults
        // that are absent from the ordered list of explicit bindings.
        if let Some(source) = &self.source {
            for action in source["actions"].as_array().into_iter().flatten() {
                let Some(name) = action["name"].as_str() else {
                    continue;
                };
                for binding in action["keys"].as_array().into_iter().flatten() {
                    if let Some(key) = binding["key"].as_str().filter(|s| !s.is_empty()) {
                        shortcuts
                            .entry((name, shortcut_args(&binding["args"])))
                            .or_insert(ShortcutLabel::Block(key));
                    }
                }
            }
        }
        CommandShortcuts(shortcuts)
    }

    pub(crate) fn tab_shortcuts(&self, held: Modifiers) -> HashMap<i64, String> {
        let mut labels = HashMap::new();
        for binding in &self.bindings {
            if let [chord] = binding.keys.as_slice()
                && binding.mode.is_none()
                && binding.action == "client.tab.goto"
                && chord.modifiers == held
                && let Some(index) = binding.args["index"].as_i64()
            {
                let mut key = chord.clone();
                key.modifiers = Modifiers::default();
                labels.entry(index).or_insert_with(|| key.to_string());
            }
        }
        labels
    }

    fn has_zellij_mode(&self, mode: &str) -> bool {
        self.bindings.iter().any(|b| {
            b.mode.as_deref() == Some(mode) && b.source.as_deref() == Some(presets::ZELLIJ_LAYER)
        })
    }

    pub(crate) fn mode_hint(
        &self,
        available: impl Fn(&str, &Value) -> bool,
    ) -> Option<(String, Vec<String>)> {
        let mode = self.active.last().filter(|m| !m.follows_copy)?;
        let from_zellij = self.has_zellij_mode(&mode.name);
        if let Some((badge, hints)) = presets::mode_banner(&mode.name, from_zellij) {
            return Some((
                badge.to_owned(),
                hints.iter().map(|s| (*s).to_owned()).collect(),
            ));
        }
        let mut keys = std::collections::BTreeMap::new();
        for binding in &self.bindings {
            if binding.mode.as_deref() == Some(mode.name.as_str())
                && !binding.spelling.is_empty()
                && (matches!(
                    binding.action.as_str(),
                    "client.key.forward"
                        | "client.mode.enter"
                        | "client.mode.exit"
                        | "client.mode.exit_all"
                ) || available(&binding.action, &binding.args))
            {
                let key = &binding.spelling[0];
                keys.entry(key).or_insert_with(|| {
                    if binding.spelling.len() > 1 {
                        format!("{key} …")
                    } else {
                        format!(
                            "{key}  {}",
                            action_title(&binding.action).unwrap_or(&binding.action)
                        )
                    }
                });
            }
        }
        Some((mode.name.to_uppercase(), keys.into_values().collect()))
    }

    pub(crate) fn sequence_hints(&self, available: impl Fn(&str, &Value) -> bool) -> Vec<String> {
        if self.prefix.is_empty() {
            return Vec::new();
        }
        let mut next = std::collections::BTreeMap::new();
        for depth in (0..=self.active.len()).rev() {
            let mode = depth.checked_sub(1).map(|i| self.active[i].name.as_str());
            for binding in &self.bindings {
                if binding.mode.as_deref() == mode
                    && binding.keys.len() > self.prefix.len()
                    && self
                        .prefix
                        .iter()
                        .zip(&binding.keys)
                        .all(|(stroke, key)| stroke.matches(key))
                    && available(&binding.action, &binding.args)
                {
                    let key = &binding.spelling[self.prefix.len()];
                    next.entry(key).or_insert_with(|| {
                        if binding.keys.len() > self.prefix.len() + 1 {
                            format!("{key} …")
                        } else {
                            format!(
                                "{key}  {}",
                                action_title(&binding.action).unwrap_or(&binding.action)
                            )
                        }
                    });
                }
            }
            if !next.is_empty() {
                break;
            }
        }
        next.into_values().collect()
    }

    pub(crate) fn set_copy_mode(&mut self, enabled: bool) {
        if self.active.iter().any(|mode| mode.follows_copy) == enabled {
            return;
        }
        self.reset();
        if enabled {
            self.active.push(ActiveMode {
                name: COPY_MODE.into(),
                once: false,
                follows_copy: true,
            });
        } else {
            self.active.retain(|mode| !mode.follows_copy);
        }
    }
    pub(crate) fn update(&mut self, response: &Value) -> bool {
        if self.source.as_deref() == Some(response) {
            return false;
        }
        self.source = Some(Arc::new(response.clone()));
        self.bindings = response["bindings"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| serde_json::from_value::<WireBinding>(item.clone()).ok())
            .filter(|item| !item.keys.is_empty())
            .map(|item| Binding {
                keys: item.keys.iter().map(|key| Chord::parse(key)).collect(),
                spelling: item.keys,
                action: item.action,
                args: item.args,
                mode: item.mode,
                source: item.source,
                block_type: item.block_type,
            })
            .collect();
        self.modes = serde_json::from_value(response["modes"].clone()).unwrap_or_default();
        self.repeating_actions = response["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|action| action["repeats"].as_bool() == Some(true))
            .filter_map(|action| action["name"].as_str().map(str::to_owned))
            .collect();
        self.active
            .retain(|active| self.modes.iter().any(|mode| mode.name == active.name));
        self.reset();
        true
    }

    pub(crate) fn snapshot(&self) -> Option<&Arc<Value>> {
        self.source
            .as_ref()
            .filter(|value| value["bindings"].is_array())
    }

    pub(crate) fn reset(&mut self) {
        self.prefix.clear();
        self.held.clear();
    }

    pub(crate) fn release(&mut self, key: &Keystroke) {
        self.held.remove(&press_id(key));
    }

    pub(crate) fn list_binding(
        &mut self,
        mode: &str,
        event: &KeyDownEvent,
        shift: bool,
        us: bool,
    ) -> Option<Shortcut> {
        let stroke = Stroke::new(&event.keystroke, shift, us);
        if stroke.logical == "esc" && !self.prefix.is_empty() {
            self.reset();
            return Some(Shortcut::Consumed);
        }
        self.prefix.push(stroke);
        let found = self.bindings.iter().find(|binding| {
            binding.mode.as_deref() == Some(mode)
                && binding.keys.len() >= self.prefix.len()
                && self
                    .prefix
                    .iter()
                    .zip(&binding.keys)
                    .all(|(stroke, key)| stroke.matches(key))
        });
        if found.is_some_and(|binding| binding.keys.len() > self.prefix.len()) {
            return Some(Shortcut::Consumed);
        }
        let incomplete = self.prefix.len() > 1;
        self.prefix.clear();
        found
            .map(|binding| Shortcut::Perform {
                action: binding.action.clone(),
                args: binding.args.clone(),
            })
            .or_else(|| incomplete.then_some(Shortcut::Consumed))
    }

    pub(crate) fn hint_delay(&self) -> Option<std::time::Duration> {
        if self.prefix.is_empty() || self.force_hints {
            return None;
        }
        self.hint_due?
            .checked_duration_since(std::time::Instant::now())
    }

    pub(crate) fn has_pending_sequence(&self) -> bool {
        !self.prefix.is_empty()
    }

    pub(crate) fn show_hints(&mut self) {
        self.force_hints = true;
    }

    pub(crate) fn hints_forced(&self) -> bool {
        self.force_hints && !self.prefix.is_empty()
    }

    pub(crate) fn resolve(
        &mut self,
        event: &KeyDownEvent,
        shift: bool,
        us: bool,
        available: impl Fn(&str, &Value) -> bool,
    ) -> Option<Shortcut> {
        self.resolve_with_copy(event, shift, us, None, || false, available)
    }

    pub(crate) fn resolve_with_copy(
        &mut self,
        event: &KeyDownEvent,
        shift: bool,
        us: bool,
        creator: Option<&str>,
        forward_copy: impl FnOnce() -> bool,
        available: impl Fn(&str, &Value) -> bool,
    ) -> Option<Shortcut> {
        let id = press_id(&event.keystroke);
        let repeating =
            event.is_held || (self.held.contains(&id) && crate::compositor_name() == "X11");
        if repeating && !self.prefix.is_empty() {
            return Some(Shortcut::Consumed);
        }
        let key = Stroke::new(&event.keystroke, shift, us);
        let escape = key.logical == "esc" && key.modifiers == Modifiers::default();
        if escape && !self.prefix.is_empty() {
            self.prefix.clear();
            return Some(Shortcut::Consumed);
        }
        if self.prefix.is_empty() {
            self.force_hints = false;
        }
        self.prefix.push(key);
        let mut choice = None;
        for depth in (0..=self.active.len()).rev() {
            let mode = depth.checked_sub(1).map(|i| self.active[i].name.as_str());
            choice = self.bindings.iter().find(|b| {
                if b.mode.as_deref() != mode {
                    return false;
                }
                if let Some(owner) = b.block_type.as_deref() {
                    return Some(owner) == creator
                        && self.prefix.len() == 1
                        && b.matches_block_key(&self.prefix[0], &event.keystroke)
                        && available(&b.action, &b.args);
                }
                b.keys.len() >= self.prefix.len()
                    && self.prefix.iter().zip(&b.keys).all(|(s, k)| s.matches(k))
                    && (b.action == "client.key.forward" || available(&b.action, &b.args))
            });
            if choice.is_some() {
                break;
            }
            if let Some(mode) = mode {
                let from_zellij = self.has_zellij_mode(mode);
                if presets::is_passthrough_mode(mode, from_zellij) {
                    self.prefix.clear();
                    return None;
                }
                let declaration = self.modes.iter().find(|m| m.name == mode);
                if escape && mode != COPY_MODE {
                    self.active.pop();
                    self.prefix.clear();
                    self.held.insert(id);
                    return Some(Shortcut::Consumed);
                }
                if mode == COPY_MODE
                    || presets::is_exclusive_mode(mode, from_zellij)
                    || declaration.is_some_and(|m| {
                        m.exclusive
                            || m.blocked.iter().flatten().any(|keys| {
                                self.prefix.len() == keys.len()
                                    && self
                                        .prefix
                                        .iter()
                                        .zip(keys)
                                        .all(|(s, k)| s.matches(&Chord::parse(k)))
                            })
                    })
                {
                    self.prefix.clear();
                    self.held.insert(id);
                    return Some(Shortcut::Consumed);
                }
            }
        }
        let Some(binding) = choice else {
            let incomplete = self.prefix.len() > 1;
            self.prefix.clear();
            if incomplete {
                self.held.insert(id);
            }
            return incomplete.then_some(Shortcut::Consumed);
        };
        if binding.block_type.is_some() {
            // The block gets first refusal, including when a text field is active.
            self.prefix.clear();
            return Some(Shortcut::Forward { prefix: Vec::new() });
        }
        if binding.keys.len() > self.prefix.len() {
            self.hint_due = Some(std::time::Instant::now() + std::time::Duration::from_millis(350));
            self.held.insert(id);
            return Some(Shortcut::Consumed);
        }
        if binding.action == "client.key_hints.show" && self.prefix.len() > 1 {
            self.prefix.pop();
            self.force_hints = true;
            self.held.insert(id);
            return Some(Shortcut::Consumed);
        }
        self.prefix.clear();
        self.held.insert(id);
        if binding.action == "pane.copy"
            && binding.mode.is_none()
            && binding.keys.len() == 1
            && forward_copy()
        {
            return Some(Shortcut::ForwardCopy);
        }
        if repeating
            && !matches!(
                binding.action.as_str(),
                "client.key.forward"
                    | "pane.copy_mode.move"
                    | "pane.resize"
                    | "client.scroll.page_up"
                    | "client.scroll.page_down"
                    | "client.scroll.lines"
                    | "client.scroll.pages"
            )
            && !self.repeating_actions.contains(&binding.action)
        {
            return Some(Shortcut::Consumed);
        }
        // A one-shot mode only expires after one of its own bindings runs.
        // A binding inherited from a lower layer leaves that mode active.
        if let Some(name) = &binding.mode {
            if presets::exits_mode(name, &binding.action, binding.source.as_deref()) {
                self.active.retain(|m| m.follows_copy);
            } else if let Some(i) = self.active.iter().rposition(|m| m.name == *name)
                && self.active[i].once
                && !(binding.action == "client.mode.exit" && i + 1 == self.active.len())
            {
                self.active.remove(i);
            }
        }
        let result = match binding.action.as_str() {
            "client.key.forward" => Shortcut::Forward {
                prefix: binding.spelling[..binding.spelling.len() - 1].to_vec(),
            },
            "client.mode.enter" => {
                if let Some(name) = binding.args["name"].as_str()
                    && self.modes.iter().any(|m| m.name == name)
                {
                    if binding.args["replace"].as_bool() == Some(true) {
                        self.active.retain(|m| m.follows_copy);
                    }
                    self.active.push(ActiveMode {
                        name: name.to_owned(),
                        once: binding.args["once"].as_bool().unwrap_or(false),
                        follows_copy: false,
                    });
                }
                Shortcut::Consumed
            }
            "client.mode.exit" => {
                self.active.pop();
                Shortcut::Consumed
            }
            "client.mode.exit_all" => {
                self.active.clear();
                Shortcut::Consumed
            }
            _ => Shortcut::Perform {
                action: binding.action.clone(),
                args: binding.args.clone(),
            },
        };
        Some(result)
    }
}

fn press_id(stroke: &Keystroke) -> String {
    if stroke.key.len() == 1 && stroke.key.is_ascii() {
        us_base(char::from(stroke.key.as_bytes()[0])).to_string()
    } else {
        stroke.key.to_lowercase()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_shortcuts_follow_merged_order_and_match_action_arguments() {
        let mut map = WorkspaceKeymap::default();
        map.update(&json!({"bindings": [
            {"keys":["ctrl+f10"],"action":"client.tab.new","source":"recorded-shortcuts"},
            {"keys":["cmd+t"],"action":"client.tab.new","source":"default"},
            {"keys":["ctrl+b","[KeyC]"],"action":"session.switch","args":{}},
            {"keys":["super+[Digit3]"],"action":"client.tab.goto","args":{"index":3}},
            {"keys":["cmd+,"],"action":"client.settings"},
            {"keys":["f"],"action":"pane.copy_mode.find","mode":"copy_mode"}
        ]}));
        let shortcuts = map.command_shortcuts();
        for (action, args, expected) in [
            ("client.tab.new", Value::Null, Some("Ctrl+F10")),
            ("session.switch", Value::Null, Some("Ctrl+B, C")),
            ("client.tab.goto", json!({"index":3}), Some("Super+3")),
            ("client.tab.goto", Value::Null, None),
            ("client.settings", json!({}), Some("Super+Comma")),
            ("pane.copy_mode.find", Value::Null, None),
        ] {
            assert_eq!(shortcuts.label(action, &args).as_deref(), expected);
        }
    }

    fn key(text: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(text).unwrap(),
            is_held: false,
        }
    }

    #[test]
    fn block_keys_match_modified_characters_and_page_aliases() {
        for (wire, input, text, matches) in [
            ("pgup", "pageup", None, true),
            ("pgdown", "pagedown", None, true),
            ("ctrl+f", "ctrl-f", Some("\u{6}"), true),
            ("alt+f", "alt-f", Some("ƒ"), true),
            ("shift+g", "shift-g", Some("G"), true),
            ("shift+g", "g", Some("g"), false),
            ("ctrl+shift+f", "ctrl-shift-f", Some("\u{6}"), true),
            ("ctrl+?", "ctrl-shift-/", None, true),
            ("ctrl+?", "ctrl-/", None, false),
            ("ctrl+/", "ctrl-shift-/", None, false),
            ("g", "shift-g", Some("G"), false),
            ("G", "g", Some("g"), false),
        ] {
            let mut map = WorkspaceKeymap::default();
            map.update(
                &json!({"bindings":[{"keys":[wire],"action":"demo.go","block_type":"demo"}]}),
            );
            let mut event = key(input);
            event.keystroke.key_char = text.map(str::to_owned);
            let result =
                map.resolve_with_copy(&event, false, true, Some("demo"), || false, |_, _| true);
            assert_eq!(
                matches!(result, Some(Shortcut::Forward { .. })),
                matches,
                "{wire} / {input}"
            );
        }
    }

    #[test]
    fn block_key_labels_use_client_formatting_and_preserve_letter_case() {
        for (key, expected) in [
            ("g", "g"),
            ("G", "G"),
            ("esc", "Esc"),
            ("enter", "Enter"),
            ("pgup", "Page Up"),
            ("pgdown", "Page Down"),
            ("shift+tab", "Shift+Tab"),
            ("ctrl+shift+tab", "Ctrl+Shift+Tab"),
        ] {
            let mut map = WorkspaceKeymap::default();
            map.update(&json!({"actions":[{"name":"action","keys":[{"key":key}]}]}));
            assert_eq!(
                map.command_shortcuts()
                    .label("action", &json!({}))
                    .as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn read_only_block_does_not_hide_client_find() {
        let mut map = WorkspaceKeymap::default();
        map.update(&json!({"bindings":[
            {"keys":["ctrl+f"],"block_type":"demo","action":"demo.filter"},
            {"keys":["ctrl+f"],"action":"client.find.open"}
        ]}));
        let shortcut = map.resolve_with_copy(
            &key("ctrl-f"),
            false,
            true,
            Some("demo"),
            || false,
            |action, _| action == "client.find.open",
        );
        assert!(
            matches!(shortcut, Some(Shortcut::Perform{action,..}) if action == "client.find.open")
        );
    }

    #[test]
    fn block_keys_preserve_case_and_only_shadow_later_bindings_in_their_block() {
        let mut map = WorkspaceKeymap::default();
        map.update(&json!({
            "bindings":[
                {"keys":["G"],"block_type":"demo","action":"demo.go"},
                {"keys":["?"],"block_type":"demo","action":"demo.help"},
                {"keys":["ctrl+f"],"block_type":"demo","action":"demo.filter"},
                {"keys":["ctrl+f"],"action":"client.find.open"},
                {"keys":["g"],"action":"session.switch"}
            ],
            "actions":[
                {"name":"demo.go","keys":[{"key":"G"},{"key":"home"}]},
                {"name":"demo.help","keys":[{"key":"?"}]},
                {"name":"demo.view","keys":[{"key":"h","args":{"view":"hex"}}]}
            ]
        }));
        let labels = map.command_shortcuts();
        assert_eq!(labels.label("demo.go", &Value::Null).as_deref(), Some("G"));
        assert_eq!(
            labels.label("demo.help", &Value::Null).as_deref(),
            Some("?")
        );
        assert_eq!(labels.label("demo.view", &Value::Null), None);
        assert_eq!(
            labels.label("demo.view", &json!({"view":"hex"})).as_deref(),
            Some("h")
        );
        let mut resolve = |mut event: KeyDownEvent, text: Option<&str>, creator| {
            event.keystroke.key_char = text.map(str::to_owned);
            let result =
                map.resolve_with_copy(&event, false, true, Some(creator), || false, |_, _| true);
            map.release(&event.keystroke);
            result
        };
        for (input, text) in [
            ("shift-g", Some("G")),
            ("shift-/", Some("?")),
            ("ctrl-f", None),
        ] {
            assert_eq!(
                resolve(key(input), text, "demo"),
                Some(Shortcut::Forward { prefix: vec![] })
            );
        }
        assert!(
            matches!(resolve(key("g"), Some("g"), "demo"), Some(Shortcut::Perform {action, ..}) if action == "session.switch")
        );
        assert!(
            matches!(resolve(key("ctrl-f"), None, "other"), Some(Shortcut::Perform {action, ..}) if action == "client.find.open")
        );
    }

    fn press(map: &mut WorkspaceKeymap, event: &KeyDownEvent) -> Option<Shortcut> {
        let result = map.resolve(event, event.keystroke.modifiers.shift, true, |_, _| true);
        map.release(&event.keystroke);
        result
    }

    #[test]
    fn rex_merges_each_mac_terminal_shortcut_without_a_shadowing_binding() -> anyhow::Result<()> {
        use crate::workspace::workspace_worker::test_server::Server;
        let server = Server::start()?;
        let merged: Value = serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "client.keymap",
            &default_keymap_request().to_string(),
        ])?)?;
        let bindings = merged["bindings"].as_array().expect("merged bindings");
        for (trigger, chord) in [
            ("alt+left", "alt+b"),
            ("alt+right", "alt+f"),
            ("cmd+left", "ctrl+a"),
            ("cmd+right", "ctrl+e"),
            ("cmd+backspace", "ctrl+u"),
        ] {
            let mut matches = bindings
                .iter()
                .filter(|binding| binding["mode"].is_null() && binding["keys"] == json!([trigger]));
            let entry = matches
                .next()
                .unwrap_or_else(|| panic!("missing {trigger}"));
            assert_eq!(entry["action"], "pane.send_key", "{trigger}");
            assert_eq!(entry["args"]["key"], chord, "{trigger}");
            assert!(matches.next().is_none(), "conflicting {trigger} binding");
        }
        Ok(())
    }

    #[test]
    fn send_key_and_prompt_defaults_resolve_to_mac_actions() {
        let request = default_keymap_request();
        let bindings = request["defaults"][0]["bindings"].as_array().unwrap();
        let mut map = WorkspaceKeymap::default();
        map.update(&json!({"bindings": bindings.iter().rev().collect::<Vec<_>>()}));
        for (chord, action, args) in [
            ("super-backspace", "pane.send_key", json!({"key":"ctrl+u"})),
            ("super-left", "pane.send_key", json!({"key":"ctrl+a"})),
            ("super-right", "pane.send_key", json!({"key":"ctrl+e"})),
            ("alt-left", "pane.send_key", json!({"key":"alt+b"})),
            ("alt-right", "pane.send_key", json!({"key":"alt+f"})),
            ("super-up", "client.prompt.previous", Value::Null),
            ("super-down", "client.prompt.next", Value::Null),
        ] {
            assert_eq!(
                press(&mut map, &key(chord)),
                Some(Shortcut::Perform {
                    action: action.to_owned(),
                    args
                }),
                "{chord}"
            );
        }
        map.update(&json!({"bindings":[
            {"keys":["ctrl+l"],"action":"pane.send_key","args":{"key":"ctrl+l"}}
        ]}));
        assert_eq!(
            press(&mut map, &key("ctrl-l")),
            Some(Shortcut::Perform {
                action: "pane.send_key".into(),
                args: json!({"key":"ctrl+l"})
            })
        );
    }

    #[test]
    fn nonprinting_bindings_match_native_key_names_and_positions() {
        for (native, logical, position) in [
            ("back", "browser_back", "[BrowserBack]"),
            ("xf86audioplay", "media_play_pause", "[MediaPlayPause]"),
            ("up", "numpad_up", "[NumpadUp]"),
        ] {
            let stroke = Stroke::new(
                &Keystroke {
                    xkb_key_name: None,
                    is_keypad: native == "up",
                    key: native.into(),
                    ..Default::default()
                },
                false,
                true,
            );
            assert!(stroke.matches(&Chord::parse(logical)));
            assert!(stroke.matches(&Chord::parse(position)));
            if native == "up" {
                assert!(!stroke.matches(&Chord::parse("up")));
            }
        }
        let letter = Stroke::new(
            &Keystroke {
                key: "q".into(),
                ..Default::default()
            },
            false,
            true,
        );
        assert!(!letter.matches(&Chord::parse("key_q")));
        assert!(letter.matches(&Chord::parse("[KeyQ]")));
    }

    #[test]
    fn mac_defaults_match_physical_digits_and_leave_ctrl_c_for_terminal() {
        let request = default_keymap_request();
        let mut map = WorkspaceKeymap::default();
        // The real server returns them highest-priority first.
        let bindings: Vec<_> = request["defaults"][0]["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .rev()
            .cloned()
            .collect();
        map.update(&json!({"bindings": bindings}));
        assert_eq!(
            press(&mut map, &key("super-3")),
            Some(Shortcut::Perform {
                action: "client.tab.goto".into(),
                args: json!({"index":3}),
            })
        );
        let copy = key("ctrl-c");
        assert_eq!(
            map.resolve(&copy, false, true, |id, _| id != "pane.copy"),
            None
        );
        assert_eq!(
            press(&mut map, &copy),
            Some(Shortcut::Perform {
                action: "pane.copy".into(),
                args: Value::Null
            })
        );
        assert_eq!(
            press(&mut map, &key("ctrl-v")),
            Some(Shortcut::Perform {
                action: "pane.paste".into(),
                args: Value::Null
            })
        );
        assert_eq!(
            press(&mut map, &key("super-shift-d")),
            Some(Shortcut::Perform {
                action: "pane.split.down".into(),
                args: Value::Null,
            })
        );
    }

    #[test]
    fn remapped_copy_wins_before_forwarding_without_a_selection() {
        let mut map = WorkspaceKeymap::default();
        map.update(&json!({"bindings":[
            {"keys":["ctrl+shift+t"],"action":"pane.copy"},
            {"keys":["ctrl+shift+t"],"action":"client.tab.new"},
            {"keys":["ctrl+c"],"action":"pane.copy"},
            {"keys":["ctrl+g","c"],"action":"pane.copy"}
        ]}));
        for source in ["ctrl-shift-t", "ctrl-c"] {
            let event = key(source);
            assert_eq!(
                map.resolve_with_copy(&event, false, true, None, || true, |_, _| true),
                Some(Shortcut::ForwardCopy)
            );
            map.release(&event.keystroke);
            assert_eq!(
                press(&mut map, &event),
                Some(Shortcut::Perform {
                    action: "pane.copy".into(),
                    args: Value::Null
                })
            );
        }
        assert_eq!(press(&mut map, &key("ctrl-g")), Some(Shortcut::Consumed));
        assert_eq!(
            map.resolve_with_copy(&key("c"), false, true, None, || true, |_, _| true),
            Some(Shortcut::Perform {
                action: "pane.copy".into(),
                args: Value::Null
            })
        );
    }

    #[test]
    fn merged_overrides_prefixes_and_mode_stack_determine_the_action() {
        let mut map = WorkspaceKeymap::default();
        let data = json!({
            "bindings":[
                {"keys":["cmd+d"],"action":"unavailable"},
                {"keys":["cmd+d"],"action":"client.mode.enter","args":{"name":"resize","once":true}},
                {"keys":["h"],"action":"pane.zoom","mode":"resize"},
                {"keys":["ctrl+b","x"],"action":"client.key.forward"}
            ],
            "modes":[{"name":"resize","exclusive":true}],
        });
        map.update(&data);
        let enter = key("super-d");
        assert_eq!(
            map.resolve(&enter, false, true, |a, _| a != "unavailable"),
            Some(Shortcut::Consumed)
        );
        map.release(&enter.keystroke);
        assert_eq!(
            press(&mut map, &key("h")),
            Some(Shortcut::Perform {
                action: "pane.zoom".into(),
                args: Value::Null,
            })
        );
        assert_eq!(press(&mut map, &key("h")), None);
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        map.update(&data); // A new layout revision can carry the same keymap.
        assert_eq!(
            press(&mut map, &key("x")),
            Some(Shortcut::Forward {
                prefix: vec!["ctrl+b".into()]
            })
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("escape")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("x")), None);
        map.update(&json!({"bindings": []}));
        assert_eq!(press(&mut map, &key("super-d")), None);
    }

    #[test]
    fn list_bindings_are_local_to_the_open_list_and_leave_search_typing_alone() {
        let mut map = WorkspaceKeymap::default();
        map.update(&json!({"bindings":[
            {"mode":"palette", "keys":["j"],"action":"client.list.next"},
            {"mode":"activity", "keys":["k"],"action":"client.list.previous"},
            {"keys":["j"],"action":"pane.close"}
        ]}));
        assert_eq!(
            map.list_binding("palette", &key("j"), false, true),
            Some(Shortcut::Perform {
                action: "client.list.next".into(),
                args: Value::Null
            })
        );
        assert_eq!(map.list_binding("switcher", &key("j"), false, true), None);
        assert_eq!(map.list_binding("palette", &key("a"), false, true), None);
        assert_eq!(
            press(&mut map, &key("j")),
            Some(Shortcut::Perform {
                action: "pane.close".into(),
                args: Value::Null
            })
        );
    }

    #[test]
    fn opening_key_hints_keeps_the_sequence_pending() {
        let mut map = WorkspaceKeymap::default();
        map.update(&json!({"bindings":[
            {"keys":["ctrl+b","h"],"action":"client.key_hints.show"},
            {"keys":["ctrl+b","x"],"action":"pane.close"}
        ]}));
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("h")), Some(Shortcut::Consumed));
        assert!(map.hints_forced());
        assert_eq!(
            press(&mut map, &key("x")),
            Some(Shortcut::Perform {
                action: "pane.close".into(),
                args: Value::Null
            })
        );
        assert!(!map.hints_forced());
    }

    #[test]
    fn sequence_hints_only_render_available_next_keys_after_a_prefix() {
        let mut map = WorkspaceKeymap::default();
        map.update(&json!({"bindings":[
            {"keys":["ctrl+b","h"],"action":"pane.zoom"},
            {"keys":["ctrl+b","z","u"],"action":"pane.focus.up"},
            {"keys":["ctrl+b","q"],"action":"pane.close"}
        ]}));
        assert!(map.sequence_hints(|_, _| true).is_empty());
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        let hints = map.sequence_hints(|a, _| a != "pane.close");
        assert_eq!(
            hints,
            [
                format!("h  {}", action_title("pane.zoom").unwrap()),
                "z …".to_string()
            ]
        );
        press(&mut map, &key("h"));
        assert!(map.sequence_hints(|_, _| true).is_empty());
    }

    #[test]
    fn copy_mode_keys_are_scoped_to_the_active_pane_and_zero_can_start_a_line() {
        let mut map = WorkspaceKeymap::default();
        let defaults = default_keymap_request();
        let layer = &defaults["defaults"][0];
        let bindings: Vec<_> = layer["bindings"].as_array().unwrap().iter().rev().collect();
        map.update(&json!({"bindings":bindings,"modes":layer["modes"]}));
        assert_eq!(press(&mut map, &key("h")), None);
        map.set_copy_mode(true);
        assert_eq!(
            press(&mut map, &key("h")),
            Some(Shortcut::Perform {
                action: "pane.copy_mode.move".into(),
                args: json!({"motion":"left"})
            })
        );
        assert_eq!(press(&mut map, &key("x")), Some(Shortcut::Consumed));
        let zero = key("0");
        assert_eq!(
            map.resolve(&zero, false, true, |a, _| a != "pane.copy_mode.count"),
            Some(Shortcut::Perform {
                action: "pane.copy_mode.move".into(),
                args: json!({"motion":"line_start"})
            })
        );
        map.release(&zero.keystroke);
        assert_eq!(
            press(&mut map, &zero),
            Some(Shortcut::Perform {
                action: "pane.copy_mode.count".into(),
                args: json!({"digit":0})
            })
        );
        map.set_copy_mode(false);
        assert_eq!(press(&mut map, &key("h")), None);
    }

    #[test]
    fn tmux_and_zellij_presets_merge_cleanly_with_super_defaults() -> anyhow::Result<()> {
        use crate::workspace::workspace_worker::test_server::Server;
        let server = Server::start()?;
        let merge = |preset: KeybindPreset| -> anyhow::Result<Value> {
            let merged: Value = serde_json::from_str(&server.rex(&[
                "api",
                "call",
                "client.keymap",
                &keymap_request(preset).to_string(),
            ])?)?;
            assert_eq!(
                merged["diagnostics"],
                json!([]),
                "unexpected diagnostics for {preset:?}: {}",
                merged["diagnostics"]
            );
            Ok(merged)
        };

        // tmux preset: Ctrl+B sequences alongside Super defaults.
        let tmux_merged = merge(KeybindPreset::Tmux)?;
        let mut map = WorkspaceKeymap::default();
        map.update(&tmux_merged);
        assert_eq!(
            press(&mut map, &key("super-d")),
            Some(Shortcut::Perform {
                action: "pane.split.right".into(),
                args: Value::Null,
            })
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert!(!map.sequence_hints(|_, _| true).is_empty());
        assert_eq!(
            press(&mut map, &key("c")),
            Some(Shortcut::Perform {
                action: "client.tab.new".into(),
                args: Value::Null,
            })
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("shift-5")),
            Some(Shortcut::Perform {
                action: "pane.split.right".into(),
                args: Value::Null,
            })
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("shift-'")),
            Some(Shortcut::Perform {
                action: "pane.split.down".into(),
                args: Value::Null,
            })
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("ctrl-b")),
            Some(Shortcut::Perform {
                action: "pane.send_key".into(),
                args: json!({"key": "ctrl+b"}),
            })
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("0")),
            Some(Shortcut::Perform {
                action: "client.tab.goto".into(),
                args: json!({"index": -1}),
            })
        );

        // Zellij preset: modal tables, direct switching, auto-exit, locked passthrough,
        // Alt quick-nav, and Super defaults intact.
        let zellij_merged = merge(KeybindPreset::Zellij)?;
        map.update(&zellij_merged);
        assert_eq!(
            press(&mut map, &key("super-t")),
            Some(Shortcut::Perform {
                action: "client.tab.new".into(),
                args: Value::Null,
            })
        );
        assert_eq!(
            press(&mut map, &key("alt-left")),
            Some(Shortcut::Perform {
                action: "pane.focus.left".into(),
                args: Value::Null,
            })
        );
        // Alt+f creates a floating pane when none exist and toggles them once present.
        let alt_f = key("alt-f");
        assert_eq!(
            map.resolve(&alt_f, false, true, |a, _| a
                != "pane.minimize_all_floating"),
            Some(Shortcut::Perform {
                action: "pane.new_floating".into(),
                args: Value::Null,
            })
        );
        map.release(&alt_f.keystroke);
        assert_eq!(
            press(&mut map, &key("alt-f")),
            Some(Shortcut::Perform {
                action: "pane.minimize_all_floating".into(),
                args: Value::Null,
            })
        );

        // Restricted availability (e.g. Find bar) does not trigger Zellij mode entry.
        let ctrl_p = key("ctrl-p");
        assert_eq!(
            map.resolve(&ctrl_p, false, true, |a, _| {
                matches!(a, "client.find.next" | "client.find.previous")
            }),
            None
        );
        map.release(&ctrl_p.keystroke);

        // Pane mode: exclusive, focus stays in mode, split exits back to Normal.
        assert_eq!(press(&mut map, &key("ctrl-p")), Some(Shortcut::Consumed));
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("PANE".into())
        );
        assert_eq!(press(&mut map, &key("a")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("h")),
            Some(Shortcut::Perform {
                action: "pane.focus.left".into(),
                args: Value::Null,
            })
        );
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("PANE".into())
        );
        assert_eq!(
            press(&mut map, &key("r")),
            Some(Shortcut::Perform {
                action: "pane.split.right".into(),
                args: Value::Null,
            })
        );
        assert!(map.mode_hint(|_, _| true).is_none());

        // Direct mode switching replaces instead of stacking: Ctrl+p -> Ctrl+t -> Esc -> Normal.
        assert_eq!(press(&mut map, &key("ctrl-p")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("ctrl-t")), Some(Shortcut::Consumed));
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("TAB".into())
        );
        assert_eq!(press(&mut map, &key("escape")), Some(Shortcut::Consumed));
        assert!(map.mode_hint(|_, _| true).is_none());

        // Resize mode repeats pane.resize when key is held.
        assert_eq!(press(&mut map, &key("ctrl-n")), Some(Shortcut::Consumed));
        let mut held_l = key("l");
        assert_eq!(
            map.resolve(&held_l, false, true, |_, _| true),
            Some(Shortcut::Perform {
                action: "pane.resize".into(),
                args: json!({"direction": "right", "amount": 5}),
            })
        );
        held_l.is_held = true;
        assert_eq!(
            map.resolve(&held_l, false, true, |_, _| true),
            Some(Shortcut::Perform {
                action: "pane.resize".into(),
                args: json!({"direction": "right", "amount": 5}),
            })
        );
        map.release(&held_l.keystroke);
        assert_eq!(press(&mut map, &key("enter")), Some(Shortcut::Consumed));
        assert!(map.mode_hint(|_, _| true).is_none());

        // Locked mode passes every key (including Esc, Ctrl+p, Alt+h, Super+d) to the PTY
        // until Ctrl+g unlocks it.
        assert_eq!(press(&mut map, &key("ctrl-g")), Some(Shortcut::Consumed));
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("LOCKED".into())
        );
        for passthrough in ["escape", "ctrl-p", "alt-h", "super-d", "a"] {
            assert_eq!(press(&mut map, &key(passthrough)), None, "{passthrough}");
        }
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("LOCKED".into())
        );
        assert_eq!(press(&mut map, &key("ctrl-g")), Some(Shortcut::Consumed));
        assert!(map.mode_hint(|_, _| true).is_none());
        assert_eq!(press(&mut map, &key("ctrl-p")), Some(Shortcut::Consumed));

        // Switching back to Default clears active preset modes.
        map.update(&merge(KeybindPreset::Default)?);
        assert!(map.mode_hint(|_, _| true).is_none());
        assert_eq!(press(&mut map, &key("ctrl-p")), None);
        Ok(())
    }
}
