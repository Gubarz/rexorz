//! Desktop actions advertised to Rex, in default shortcut precedence order.
use crate::{options, workspace_ui::updates};
use serde_json::{Value, json};

pub(crate) const OPEN_URL: &str = "client.url.open";

#[derive(Clone, Copy)]
pub(super) struct ActionEntry {
    pub(super) id: &'static str,
    pub(super) title: &'static str,
    pub(super) shortcuts: &'static [&'static str],
    pub(super) palette_visible: bool,
    args: Arguments,
}

#[derive(Clone, Copy)]
enum Arguments {
    None,
    Object {
        properties: fn() -> Value,
        required: &'static [&'static str],
    },
    Setting(&'static options::Spec),
    Platform(Option<fn() -> Value>),
}

const fn action(
    id: &'static str,
    title: &'static str,
    shortcuts: &'static [&'static str],
) -> ActionEntry {
    ActionEntry {
        id,
        title,
        shortcuts,
        palette_visible: true,
        args: Arguments::None,
    }
}

impl ActionEntry {
    const fn args(mut self, properties: fn() -> Value, required: &'static [&'static str]) -> Self {
        self.args = Arguments::Object {
            properties,
            required,
        };
        self
    }

    const fn platform_args(mut self, schema: Option<fn() -> Value>) -> Self {
        self.args = Arguments::Platform(schema);
        self
    }

    const fn hide_from_palette(mut self) -> Self {
        self.palette_visible = false;
        self
    }

    pub(super) fn registration(&self) -> Value {
        let mut entry = json!({"name": self.id, "kind": "client", "title": self.title});
        let schema = match self.args {
            Arguments::None => None,
            Arguments::Object {
                properties,
                required,
            } => Some(json!({
                "type": "object", "properties": properties(), "required": required,
            })),
            Arguments::Setting(spec) => Some(spec.schema()),
            Arguments::Platform(schema) => schema.map(|build| build()),
        };
        if let Some(schema) = schema {
            entry["args"] = schema;
        }
        entry
    }
}

pub(super) fn catalog() -> impl Iterator<Item = ActionEntry> {
    ACTIONS
        .iter()
        .copied()
        .chain(options::all().map(|spec| ActionEntry {
            args: Arguments::Setting(spec),
            ..action(spec.id, spec.title, &[])
        }))
}

fn path_properties() -> Value {
    json!({"path": {"type": "string", "minLength": 1}})
}

fn paths_properties() -> Value {
    json!({
        "paths": {"type": "array", "minItems": 1, "items": {"type": "string"}}
    })
}

fn layout_properties() -> Value {
    json!({"layout": {"type": "string", "minLength": 1}})
}

fn host_properties() -> Value {
    json!({
        "host": {"type": "string"},
        "local": {"type": "boolean"},
        "read_only": {"type": "boolean"}
    })
}

fn padding_properties() -> Value {
    json!({"value": {"type": "integer", "minimum": 0, "maximum": 48}})
}

fn boolean_value() -> Value {
    json!({"value": {"type": "boolean"}})
}

fn direction_properties() -> Value {
    json!({
        "direction": {"type": "string", "enum": ["left", "right", "up", "down"]}
    })
}

fn search_direction_properties() -> Value {
    json!({
        "direction": {"type": "string", "enum": ["forward", "backward"]},
        "till": {"type": "boolean"}
    })
}

fn repeat_direction_properties() -> Value {
    json!({"direction": {"type": "string", "enum": ["same", "opposite"]}})
}

// Later defaults win when two actions share a key. In particular, closing a pane
// takes precedence over the contextual tab/window close when a pane can close.
const ACTIONS: &[ActionEntry] = &[
    action("client.window.new", "New Window", &["cmd+n"]),
    action("client.window.close", "Close Window", &["shift+cmd+w"]),
    action(
        "client.window.fullscreen.toggle",
        "Toggle Full Screen",
        &["ctrl+cmd+f"],
    ),
    action("client.close", "Close", &["cmd+w"]),
    action("client.settings", "Settings…", &["cmd+,"]),
    action("client.diagnostics", "Rexorz Diagnostics", &["shift+cmd+,"]),
    action("client.version.copy", "Copy Version Info", &[]),
    action("client.debug.copy", "Copy Debug Info", &[]),
    action("client.notice.dismiss", "Dismiss Notice", &["shift+cmd+."]),
    action("client.config.copy_path", "Copy Config File Path", &[]),
    action("client.config.reload", "Reload Config", &[]),
    action(
        "client.setting.interface.pane_padding.horizontal",
        "Padding X",
        &[],
    )
    .args(padding_properties, &[]),
    action(
        "client.setting.interface.pane_padding.vertical",
        "Padding Y",
        &[],
    )
    .args(padding_properties, &[]),
    action(
        "client.setting.interface.splits_focus.focus_follows_mouse",
        "Focus Follows Mouse",
        &[],
    )
    .args(boolean_value, &[]),
    action(
        "client.setting.themes.light.extended_palette",
        "Use Extended Light Theme Palette",
        &[],
    )
    .args(boolean_value, &[]),
    action(
        "client.setting.themes.dark.extended_palette",
        "Use Extended Dark Theme Palette",
        &[],
    )
    .args(boolean_value, &[]),
    action(
        "client.setting.interface.appearance.scheme",
        "Color Scheme",
        &[],
    ),
    action(
        "client.setting.interface.toolbar.layout",
        "Toolbar Layout",
        &[],
    ),
    action("client.setting.themes.light.palette", "Light Theme", &[]),
    action("client.setting.themes.dark.palette", "Dark Theme", &[]),
    action(
        "client.setting.terminal.typography.font",
        "Terminal Font",
        &[],
    ),
    action(
        "client.setting.terminal.cursor.blink",
        "Cursor Blink Speed",
        &[],
    ),
    action(
        "client.setting.terminal.cursor.interval",
        "Cursor Blink Interval",
        &[],
    ),
    action("client.setting.terminal.cursor.style", "Cursor Style", &[]),
    action(
        "client.setting.terminal.cursor.force",
        "Force Cursor Style",
        &[],
    ),
    action(
        "client.setting.terminal.typography.size",
        "Terminal Font Size",
        &[],
    ),
    action(
        "client.palette.toggle",
        "Command Palette…",
        &["shift+cmd+p"],
    )
    .hide_from_palette(),
    action("session.new", "New Session", &["shift+cmd+n"]).args(layout_properties, &[]),
    action("session.switch", "Change Session…", &["cmd+k"]),
    action("session.select", "Go to Session", &[])
        .args(
            || json!({"session_id": {"type": "string"}}),
            &["session_id"],
        )
        .hide_from_palette(),
    action("session.next", "Next Session", &[]),
    action("session.previous", "Previous Session", &[]),
    action("session.back", "Go Back One Session", &[]),
    action("session.recent", "Go to Recent Session", &[]),
    action("session.rename", "Rename Session", &[]),
    action("session.refresh", "Refresh Sessions", &["cmd+r"]),
    action("client.host.switch", "Switch Host", &[]).args(host_properties, &[]),
    action("client.host.add", "Add Remote Host…", &[]),
    action("client.host.remove", "Remove Host…", &[]),
    action("client.tab.new", "New Tab", &["cmd+t"]),
    action("client.tab.close", "Close Tab", &["alt+cmd+w"]),
    action("client.tab.rename", "Rename Tab", &[]),
    action("client.tab.move", "Move Tab", &[])
        .args(
            || json!({"direction": {"type": "string", "enum": ["backward", "forward"]}}),
            &["direction"],
        )
        .hide_from_palette(),
    action(
        "client.tab.move.backward",
        "Move Tab Backward",
        &["ctrl+shift+pageup"],
    ),
    action(
        "client.tab.move.forward",
        "Move Tab Forward",
        &["ctrl+shift+pagedown"],
    ),
    action("client.tab.close_others", "Close Other Tabs", &[]),
    action(
        "client.tab.next",
        "Show Next Tab",
        &["ctrl+tab", "shift+cmd+]"],
    ),
    action(
        "client.tab.previous",
        "Show Previous Tab",
        &["ctrl+shift+tab", "shift+cmd+["],
    ),
    action("client.tab.goto", "Go to Tab", &[])
        .args(|| json!({"index": {"type": "integer"}}), &["index"])
        .hide_from_palette(),
    action("client.tab.back", "Go Back One Tab", &[]),
    action(
        "client.tab.back.in_session",
        "Go Back One Tab in Session",
        &[],
    ),
    action("client.tab.recent", "Go to Recent Tab", &[]),
    action(
        "client.tab.recent.in_session",
        "Go to Recent Tab in Session",
        &["cmd+'"],
    ),
    action("pane.focus_back", "Go Back One Pane", &[]),
    action("pane.focus_back.in_tab", "Go Back One Pane in Tab", &[]),
    action(
        "pane.focus_back.in_session",
        "Go Back One Pane in Session",
        &[],
    ),
    action("pane.focus_recent", "Go to Recent Pane", &[]),
    action(
        "pane.focus_recent.in_tab",
        "Go to Recent Pane in Tab",
        &["cmd+;"],
    ),
    action("pane.split", "Split Pane", &[])
        .args(direction_properties, &["direction"])
        .hide_from_palette(),
    action("pane.split.left", "Split Pane Left", &["shift+cmd+left"]),
    action(
        "pane.split.right",
        "Split Pane Right",
        &["cmd+d", "shift+cmd+right"],
    ),
    action("pane.split.up", "Split Pane Up", &["shift+cmd+up"]),
    action(
        "pane.split.down",
        "Split Pane Down",
        &["shift+cmd+d", "shift+cmd+down"],
    ),
    action("pane.split.auto", "Split Pane Best Fit", &["cmd+enter"]),
    action("pane.focus", "Focus Pane", &[])
        .args(direction_properties, &["direction"])
        .hide_from_palette(),
    action("pane.focus.left", "Focus Pane Left", &["alt+cmd+left"]),
    action("pane.focus.right", "Focus Pane Right", &["alt+cmd+right"]),
    action("pane.focus.up", "Focus Pane Up", &["alt+cmd+up"]),
    action("pane.focus.down", "Focus Pane Down", &["alt+cmd+down"]),
    action("pane.focus_next", "Focus Next Pane", &["cmd+]"]),
    action("pane.focus_previous", "Focus Previous Pane", &["cmd+["]),
    action("pane.zoom", "Zoom Pane", &["shift+cmd+enter"]),
    action("pane.float", "Float Pane", &["alt+cmd+enter"]),
    action("pane.new_floating", "New Floating Pane", &[]),
    action(
        "pane.minimize_floating",
        "Minimize Floating Window",
        &["alt+cmd+m"],
    ),
    action(
        "pane.minimize_all_floating",
        "Minimize Floating Windows",
        &["alt+shift+cmd+enter"],
    ),
    action("pane.move", "Move Pane", &[])
        .args(
            || {
                json!({
                    "direction": {"type": "string", "enum": ["left", "right", "up", "down"]},
                    "wrap": {"type": "boolean"}
                })
            },
            &["direction"],
        )
        .hide_from_palette(),
    action("pane.move.left", "Move Pane Left", &["alt+shift+cmd+left"]),
    action(
        "pane.move.right",
        "Move Pane Right",
        &["alt+shift+cmd+right"],
    ),
    action("pane.move.up", "Move Pane Up", &["alt+shift+cmd+up"]),
    action("pane.move.down", "Move Pane Down", &["alt+shift+cmd+down"]),
    action("pane.resize", "Resize Pane", &[])
        .args(
            || {
                json!({
                    "direction": {"type": "string", "enum": ["left", "right", "up", "down"]},
                    "amount": {"type": "number"}
                })
            },
            &["direction"],
        )
        .hide_from_palette(),
    action("pane.close", "Close Pane", &["cmd+w"]),
    action("pane.close_others", "Close Other Panes", &[]),
    action("pane.balance", "Balance Splits", &[]),
    action("pane.move_to_new_tab", "Move Pane to New Tab", &[]),
    action("pane.move_to_tab", "Move Pane to Tab…", &[]),
    action("pane.send_key", "Send Key", &[]).args(
        || json!({"key": {"type": "string", "minLength": 1}}),
        &["key"],
    ),
    action(
        "client.prompt.previous",
        "Jump to Previous Prompt",
        &["cmd+up"],
    ),
    action("client.prompt.next", "Jump to Next Prompt", &["cmd+down"]),
    action("pane.rename", "Rename Pane", &[]),
    action(
        "pane.copy",
        "Copy from Pane",
        &["cmd+c", "ctrl+c", "ctrl+shift+c"],
    ),
    action("pane.copy_id", "Copy Block ID", &[]),
    action("pane.select_all", "Select All in Pane", &[]),
    action("pane.copy_mode.enter", "Enter Copy Mode", &["shift+cmd+c"]),
    action("pane.copy_mode.exit", "Exit Copy Mode", &[]).hide_from_palette(),
    action("pane.copy_mode.move", "Move Copy Mode Cursor", &[])
        .args(
            || {
                json!({
                    "motion": {"type": "string"},
                    "count": {"type": "integer", "minimum": 1}
                })
            },
            &["motion"],
        )
        .hide_from_palette(),
    action("pane.copy_mode.select", "Select in Copy Mode", &[])
        .args(
            || json!({"mode": {"type": "string", "enum": ["char", "line", "block"]}}),
            &["mode"],
        )
        .hide_from_palette(),
    action(
        "pane.copy_mode.swap_ends",
        "Swap Copy Mode Selection Ends",
        &[],
    )
    .hide_from_palette(),
    action("pane.copy_mode.yank", "Yank Copy Mode Selection", &[]).hide_from_palette(),
    action(
        "pane.copy_mode.copy_to_line_end",
        "Yank to End of Line in Copy Mode",
        &[],
    )
    .hide_from_palette(),
    action("pane.copy_mode.search", "Search in Copy Mode", &[])
        .args(search_direction_properties, &["direction"])
        .hide_from_palette(),
    action(
        "pane.copy_mode.search_again",
        "Repeat Copy Mode Search",
        &[],
    )
    .args(repeat_direction_properties, &[])
    .hide_from_palette(),
    action("pane.copy_mode.find", "Find Character in Copy Mode", &[])
        .args(search_direction_properties, &["direction"])
        .hide_from_palette(),
    action(
        "pane.copy_mode.find_again",
        "Repeat Copy Mode Character Find",
        &[],
    )
    .args(repeat_direction_properties, &[])
    .hide_from_palette(),
    action("pane.copy_mode.count", "Type Copy Mode Count", &[])
        .args(
            || json!({"digit": {"type": "integer", "minimum": 0, "maximum": 9}}),
            &["digit"],
        )
        .hide_from_palette(),
    action(
        "pane.copy_mode.open_link",
        "Open Link at Copy Mode Cursor",
        &[],
    )
    .hide_from_palette(),
    action(
        "pane.copy_mode.preview_link",
        "Preview Link at Copy Mode Cursor",
        &[],
    )
    .hide_from_palette(),
    action(
        "pane.paste",
        "Paste into Pane",
        &["cmd+v", "ctrl+v", "ctrl+shift+v"],
    ),
    action("client.find.open", "Find…", &["cmd+f"]),
    action("client.find.next", "Find Next", &["cmd+g"]),
    action("client.find.previous", "Find Previous", &["shift+cmd+g"]),
    action("client.scroll.page_up", "Scroll Page Up", &[]),
    action("client.scroll.page_down", "Scroll Page Down", &[]),
    action("client.sidebar.toggle", "Toggle Sidebar", &["cmd+/"]),
    action(
        "client.tab_style.toggle",
        "Toggle Toolbar Layout",
        &["shift+cmd+s"],
    ),
    action(
        "client.font.increase",
        "Increase Font Size",
        &["shift+cmd+=", "cmd+="],
    ),
    action("client.font.decrease", "Decrease Font Size", &["cmd+-"]),
    action("client.font.reset", "Reset Font Size", &["cmd+[Digit0]"]),
    action("client.theme.change", "Change Theme…", &[]),
    action(
        "client.appearance.switch_mode",
        "Switch Appearance Mode",
        &[],
    ),
    action("client.mode.enter", "Enter Mode", &[])
        .args(
            || {
                json!({
                    "name": {"type": "string"},
                    "once": {"type": "boolean"},
                    "replace": {"type": "boolean"}
                })
            },
            &["name"],
        )
        .hide_from_palette(),
    action("client.mode.exit", "Exit Mode", &[]).hide_from_palette(),
    action("client.mode.exit_all", "Exit All Modes", &[]).hide_from_palette(),
    action("client.key.forward", "Send Key to Server", &[]).hide_from_palette(),
    action(crate::custom_actions::ACTION, "Run Custom Action", &[])
        .args(
            || {
                json!({
                    "id": {"type": "string"},
                    "title": {"type": "string"},
                    "label": {"type": ["string", "null"]},
                    "placement": {"type": "object"},
                    "command": {"type": "array", "items": {"type": "string"}},
                    "shell": {"type": "string"},
                    "cwd": {},
                    "capture": {"type": "string"},
                    "template": {"type": ["string", "null"]},
                    "target": {},
                    "paste_mode": {"type": "string"},
                    "submit": {"type": "boolean"},
                    "trim_trailing_newline": {"type": "boolean"},
                    "on_nonzero_exit": {"type": "string"}
                })
            },
            &["id"],
        )
        .hide_from_palette(),
    action(
        "rexorz.settings.custom_actions",
        "Manage Custom Actions…",
        &[],
    ),
    action(
        "client.host.open_in_new_window",
        "Open Host in New Window…",
        &[],
    )
    .args(host_properties, &[]),
    action("session.new.with_layout", "New Session with Layout…", &[]).args(layout_properties, &[]),
    action(
        "session.layout.save_current",
        "Save Current Session as Layout…",
        &[],
    )
    .args(
        || {
            json!({
                "name": {"type": "string", "minLength": 1},
                "include_cwd": {"type": "boolean"}
            })
        },
        &[],
    ),
    action("client.onboarding", "Open Onboarding Session…", &[]),
    action("client.permissions", "Grant System Permissions…", &[]),
    action("client.visibility.toggle", "Toggle Visibility", &[]),
    action("client.pair_device", "Pair Device with QR Code…", &[]),
    action("client.update.accept", "Install Update", &["shift+cmd+u"]),
    action(
        "client.update.accept_when_idle",
        "Relaunch when Idle",
        &["alt+shift+cmd+u"],
    ),
    action(
        "client.update.check",
        "Check for Updates in Background",
        &[],
    ),
    action("client.update.status", "Report Update Status", &[]),
    action("client.update.install", "Install Update and Relaunch", &[]),
    action("client.update.set_automation", "Set Update Automation", &[])
        .platform_args(updates::AUTOMATION_SCHEMA),
    action("client.update.set_channel", "Set Update Channel", &[])
        .platform_args(updates::CHANNEL_SCHEMA),
    action("client.shortcuts.edit", "Change Shortcut…", &[]),
    action("client.agents.setup", "Install Rex for Agents", &[]),
    action("client.server.restart", "Restart Server…", &[]),
    action(
        "session.new.on_host",
        "New Session on Host…",
        &["alt+shift+cmd+n"],
    )
    .args(
        || {
            json!({
                "host": {"type": "string"},
                "local": {"type": "boolean"},
                "layout": {"type": "string", "minLength": 1}
            })
        },
        &[],
    ),
    action("session.close", "Close Session", &[]),
    action("session.undo_close", "Undo Close", &["shift+cmd+t"]),
    action("session.collapse", "Collapse Session", &[]),
    action("session.expand", "Expand Session", &[]),
    action("session.collapse_others", "Collapse Other Sessions", &[]),
    action("client.host.forward_port", "Forward Port…", &[]).args(
        || {
            json!({
                "target": {"type": "string"},
                "local_port": {"type": "integer", "minimum": 0, "maximum": 65535},
                "close": {"type": "string"}
            })
        },
        &[],
    ),
    action("client.host.listening_ports", "Show Listening Ports…", &[]),
    action("client.host.connect", "Connect Host…", &[]).args(host_properties, &[]),
    action("client.host.disconnect", "Disconnect Host…", &[])
        .args(|| json!({"host": {"type": "string"}}), &[]),
    action(
        "client.tab.move_to_new_window",
        "Move Tab to New Window",
        &[],
    ),
    action("client.tab.move_to_session", "Move Tab to Session…", &[]).args(
        || {
            json!({
                "session_id": {"type": "string"},
                "window_id": {"type": "string"},
                "to_session_id": {"type": "string"}
            })
        },
        &[],
    ),
    action("client.navigate.back", "Navigate Back", &["alt+cmd+["]),
    action(
        "client.navigate.forward",
        "Navigate Forward",
        &["alt+cmd+]"],
    ),
    action("client.tab.mute", "Mute Tab", &[]),
    action("client.tab.unread", "Mark as Unread", &["alt+cmd+u"]),
    action("pane.go_to_directory", "Go to Directory…", &["shift+cmd+g"]).args(path_properties, &[]),
    action("pane.go_to", "Go to Anything…", &["cmd+p"]),
    action("pane.view_activity", "View Activity…", &[]),
    action("pane.insert_path", "Insert Path…", &["ctrl+cmd+i"]).args(path_properties, &[]),
    action("pane.insert_photo", "Insert Photo…", &[]).args(paths_properties, &[]),
    action("pane.insert_file", "Insert File…", &[]).args(paths_properties, &[]),
    action("pane.download", "Download File…", &[]).args(path_properties, &[]),
    action("client.scratchpad.toggle", "Scratchpads…", &[])
        .args(|| json!({"name": {"type": "string", "minLength": 1}}), &[]),
    action("client.host.discover", "Discover Rex Server…", &[]),
    action(OPEN_URL, "Open URL", &[])
        .args(
            || json!({"url": {"type": "string", "minLength": 1}}),
            &["url"],
        )
        .hide_from_palette(),
    action("client.browser.open", "Open Browser in Split", &[]),
    action("rexorz.browser.split", "New Browser Split", &[]),
    action("client.quick_look", "Quick Look", &["cmd+y"]),
    action(
        "client.sidebar.activity.toggle",
        "Toggle Activity",
        &["cmd+."],
    ),
    action(
        "client.sidebar.activity.by_session",
        "Show Activity by Session",
        &[],
    ),
    action(
        "client.sidebar.activity.by_priority",
        "Show Activity by Priority",
        &[],
    ),
    action(
        "client.sidebar.activity.jump_blocked",
        "Jump to Oldest Blocked Pane",
        &["alt+cmd+j"],
    ),
    action(
        "client.sidebar.filter.focus",
        "Focus Tab Filter",
        &["alt+cmd+f"],
    ),
    action("client.toolbar.reveal", "Reveal Toolbar", &["alt+cmd+t"]),
    action(
        "client.pane_header.reveal",
        "Reveal Pane Header",
        &["alt+shift+cmd+t"],
    ),
    action("client.theme.import", "Import Theme File", &[])
        .args(|| json!({"path": {"type": "string"}}), &[]),
];
