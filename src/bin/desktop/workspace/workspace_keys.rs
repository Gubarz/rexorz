//! Resolve the workspace's server-merged Rex shortcuts before terminal input.

use crate::terminal::terminal_pane::input::{event_key_code, nonprinting_key, us_base};
use gpui::{KeyDownEvent, Keystroke, Modifiers};
use rex_api::workspace::{
    chord::KeyChord,
    keymap::{
        ActionDecl, ClientKeymap, KeyBinding, KeyMode, KeymapLayer, KeymapRequest, shortcut_args,
    },
};
use rex_commands::{Builtin, Command};
use rex_config::{options, preferences::KeybindPreset};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fmt,
    sync::{Arc, OnceLock},
};

mod presets;

fn additional_actions() -> impl Iterator<Item = (&'static str, &'static str)> {
    options::all()
        .map(|s| (s.id, s.title))
        .chain(
            crate::workspace::workspace_ui::settings_actions::ACTIONS
                .iter()
                .copied(),
        )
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
}

pub(crate) fn action_title(name: &str) -> Option<&'static str> {
    Builtin::from_id(name)
        .map(Builtin::title)
        .or_else(|| additional_actions().find_map(|(id, title)| (id == name).then_some(title)))
}

pub(crate) fn declares_client_action(name: &str) -> bool {
    action_title(name).is_some()
}

/// Actions requiring a key event, a specific argument, or an active copy-mode
/// binding have separate entry points. All other titles come from the same
/// catalog Rex advertises, including settings and commands with their own picker.
pub(crate) fn palette_commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    Builtin::ALL
        .iter()
        .filter(|command| command.in_palette())
        .map(|command| (command.id(), command.title()))
        .chain(additional_actions().filter(|(id, _)| {
            !crate::workspace::workspace_ui::settings_actions::automation_action(id)
        }))
}

#[cfg(test)]
pub(crate) fn default_keymap_request() -> KeymapRequest {
    keymap_request(KeybindPreset::Default)
}

pub(crate) fn keymap_defaults(preset: KeybindPreset) -> Vec<KeymapLayer> {
    let mut bindings = Vec::new();
    for &command in Builtin::ALL {
        for &key in command.defaults() {
            bindings.push(KeyBinding::new(command.id(), [key]));
        }
    }
    for digit in 1..=9 {
        let index = if digit == 9 { -1 } else { digit };
        let mut binding = KeyBinding::new(Builtin::TabGoto.id(), [format!("cmd+[Digit{digit}]")]);
        binding.args = json!({"index": index});
        bindings.push(binding);
    }
    for (shortcut, key) in [
        ("cmd+backspace", "ctrl+u"),
        ("cmd+left", "ctrl+a"),
        ("cmd+right", "ctrl+e"),
        ("alt+left", "alt+b"),
        ("alt+right", "alt+f"),
    ] {
        let mut binding = KeyBinding::new(Builtin::PaneSendKey.id(), [shortcut]);
        binding.args = json!({"key": key});
        bindings.push(binding);
    }
    bindings.extend(copy_bindings());
    let modes = [COPY_MODE, "switcher", "palette", "activity"]
        .into_iter()
        .map(|name| KeyMode {
            name: name.into(),
            exclusive: name == COPY_MODE,
            ..Default::default()
        })
        .collect();
    let mut layers = vec![KeymapLayer {
        name: "default".into(),
        bindings,
        modes,
        ..Default::default()
    }];
    layers.extend(presets::extra_layers(preset));
    layers
}

pub(crate) fn keymap_request(preset: KeybindPreset) -> KeymapRequest {
    KeymapRequest {
        actions: builtin_actions().to_vec(),
        defaults: keymap_defaults(preset),
        ..Default::default()
    }
}

pub(crate) fn builtin_actions() -> &'static [ActionDecl] {
    static BUILTIN: OnceLock<Vec<ActionDecl>> = OnceLock::new();
    BUILTIN.get_or_init(build_actions)
}

fn build_actions() -> Vec<ActionDecl> {
    let mut actions = Vec::new();
    for &command in Builtin::ALL {
        let mut action = ActionDecl::client(command.id(), command.title());
        if let Some(schema) = command
            .schema()
            .or_else(|| crate::workspace::workspace_ui::updates::update_schema(command))
        {
            action.args = schema;
        }
        match command {
            Builtin::ThemeSetColor => {
                action.description = Some(
                    "Edit one terminal or application color in the active theme. Bundled themes are copied. The current appearance mode is preserved. To create a complete named theme, use client.theme.import.".into(),
                );
            }
            Builtin::ThemeImport => {
                action.description = Some(
                    "Create and apply a complete named Rexorz theme in one call. The saved theme includes terminal colors, application colors, focus ring, glass and background opacity. Use args.examples for a complete appearance. The result confirms saved colors, appearance and settings.".into(),
                );
                action.args = theme_import_schema();
            }
            _ => {}
        }
        actions.push(action);
    }
    for (name, title) in additional_actions() {
        let mut action = ActionDecl::client(name, title);
        if let Some(spec) = options::find(name) {
            action.args = spec.schema();
            action.description = Some(spec.action_description().into());
        } else if let Some(schema) = crate::workspace::workspace_ui::settings_actions::schema(name)
            .or_else(|| crate::workspace::workspace_ui::config_actions::config_action_schema(name))
            .or_else(|| {
                crate::workspace::workspace_ui::preference_documents::document_action_schema(name)
            })
        {
            action.args = schema;
        }
        actions.push(action);
    }
    actions
}

fn theme_import_schema() -> Value {
    let rgb = json!({"type":"string","pattern":"^#?[0-9a-fA-F]{6}$"});
    #[expect(
        clippy::expect_used,
        reason = "The appearance settings catalog defines this ID"
    )]
    let border = options::find(options::appearance::BORDER_COLOR)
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
    documented.insert(options::hosts::WARM_BACKGROUND_PANES);
    documented.insert(options::hosts::SUPERLOGICAL_NETWORKING);
    documented.insert("session.new.with_layout");
    documented.insert("session.layout.save_current");
    documented.insert("client.scratchpad.toggle");
    documented.insert("client.host.discover");
    documented.insert("client.host.listening_ports");
    documented.insert("client.browser.open");
    documented.insert("client.url.open");
    documented.insert("rexorz.browser.split");
    documented.insert("rexorz.block.split");
    documented.insert(options::appearance::SIDEBAR_STATE);
    documented.insert(options::appearance::UNDO_CLOSE_ENABLED);
    documented.insert(options::appearance::UNDO_CLOSE_SECONDS);
    documented.insert(options::general::AGENT_SKILL_ENABLED);
    documented.extend(
        crate::config::agent_skills::ACTIONS
            .iter()
            .map(|(id, _, _)| *id),
    );
    documented.extend(options::FIELDS.iter().map(|spec| spec.id));
    documented.extend(
        crate::workspace::workspace_ui::settings_actions::ACTIONS
            .iter()
            .chain(crate::workspace::workspace_ui::preference_documents::ACTIONS)
            .map(|(id, _)| *id),
    );
    documented.extend(crate::workspace::workspace_ui::config_actions::catalog().map(|(id, _)| id));
    let request = default_keymap_request();
    let advertised: HashSet<_> = request.actions.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        request.actions.len(),
        advertised.len(),
        "duplicate action registration"
    );
    assert_eq!(advertised, documented);
}

fn copy_bindings() -> Vec<KeyBinding> {
    let mut result = Vec::new();
    let mut bind = |keys: &[&str], action: Builtin, args: Value| {
        for key in keys {
            let mut binding = KeyBinding::new(action.id(), [*key]);
            binding.mode = Some(COPY_MODE.into());
            binding.args = args.clone();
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
        bind(keys, Builtin::PaneCopyModeMove, json!({"motion":motion}));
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
        bind(
            &[key],
            Builtin::PaneCopyModeMove,
            json!({"motion":motion,"extend":true}),
        );
    }
    for (key, mode) in [("v", "char"), ("shift+v", "line"), ("ctrl+v", "block")] {
        bind(&[key], Builtin::PaneCopyModeSelect, json!({"mode":mode}));
    }
    for (key, action, direction) in [
        ("/", Builtin::PaneCopyModeSearch, "forward"),
        ("shift+/", Builtin::PaneCopyModeSearch, "backward"),
        ("n", Builtin::PaneCopyModeSearchAgain, "same"),
        ("shift+n", Builtin::PaneCopyModeSearchAgain, "opposite"),
        (";", Builtin::PaneCopyModeFindAgain, "same"),
        (",", Builtin::PaneCopyModeFindAgain, "opposite"),
    ] {
        bind(&[key], action, json!({"direction":direction}));
    }
    for (key, dir, till) in [
        ("f", "forward", false),
        ("shift+f", "backward", false),
        ("t", "forward", true),
        ("shift+t", "backward", true),
    ] {
        bind(
            &[key],
            Builtin::PaneCopyModeFind,
            json!({"direction":dir,"till":till}),
        );
    }
    for (action, keys) in [
        (Builtin::PaneCopyModeExit, &["esc", "q"][..]),
        (Builtin::PaneCopyModeSwapEnds, &["o"]),
        (Builtin::PaneCopyModeYank, &["y", "enter"]),
        (Builtin::PaneCopyModeCopyToLineEnd, &["shift+d"]),
        (Builtin::PaneCopyModeOpenLink, &["ctrl+o"]),
        (Builtin::PaneCopyModePreviewLink, &["ctrl+p"]),
    ] {
        bind(keys, action, Value::Null);
    }
    for digit in 0..=9 {
        bind(
            &[&digit.to_string()],
            Builtin::PaneCopyModeCount,
            json!({"digit":digit}),
        );
    }
    result
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chord {
    pub(crate) modifiers: Modifiers,
    pub(crate) key: String,
}

impl Chord {
    pub(crate) fn parse(key: &str) -> Self {
        let chord = KeyChord::parse(key);
        Self {
            modifiers: Modifiers {
                platform: chord.platform,
                control: chord.control,
                alt: chord.alt,
                shift: chord.shift,
                ..Default::default()
            },
            key: chord.key,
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

    fn matches_block_key(&self, chords: &[Chord], spelling: &[String], event: &Keystroke) -> bool {
        let ([chord], [key]) = (chords, spelling) else {
            return false;
        };
        // Block bindings use the character as typed, including case and punctuation.
        // Named and physical keys still use the ordinary modifier rules.
        if chord.key.chars().count() != 1 {
            return self.matches(chord);
        }
        let Some(ch) = key.chars().next_back() else {
            return false;
        };
        let mods = self.modifiers;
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
        mods == expected && (self.logical == chord.key || self.logical.chars().eq([base]))
    }
}

enum ShortcutLabel<'a> {
    Chords(&'a [Chord]),
    Block(&'a str),
}

pub(crate) struct CommandShortcuts<'a>(HashMap<(&'a str, &'a Value), ShortcutLabel<'a>>);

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

struct ActiveMode {
    name: String,
    once: bool,
    follows_copy: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Shortcut {
    Command(Command),
    Perform { action: String, args: Value },
    Forward { prefix: Vec<String> },
    ForwardCopy,
    Consumed,
}

/// Borrow the keymap until an eligible command actually needs to be dispatched.
pub(crate) enum ShortcutCandidate<'a> {
    Command(Command),
    Binding(&'a KeyBinding),
}

impl<'a> ShortcutCandidate<'a> {
    fn from_binding(binding: &'a KeyBinding) -> Option<(Option<Builtin>, Self)> {
        let builtin = Builtin::from_id(&binding.action);
        let decoded = builtin.map_or(Ok(None), |id| Command::decode(id, &binding.args));
        let shortcut = match decoded.ok()? {
            Some(command) => Self::Command(command),
            None => Self::Binding(binding),
        };
        Some((builtin, shortcut))
    }

    fn into_shortcut(self) -> Shortcut {
        match self {
            Self::Command(command) => Shortcut::Command(command),
            Self::Binding(binding) => Shortcut::Perform {
                action: binding.action.clone(),
                args: binding.args.clone(),
            },
        }
    }
}

// The merged keymap owns action metadata and original spellings. The
// desktop caches parsed chords in that order and a fast repeat lookup.
struct CompiledKeymap {
    source: Arc<ClientKeymap>,
    chords: Vec<Vec<Chord>>,
    repeating_actions: HashSet<String>,
}

impl CompiledKeymap {
    fn has_zellij_mode(&self, mode: &str) -> bool {
        self.bindings().any(|(b, _)| {
            b.mode.as_deref() == Some(mode) && b.source.as_deref() == Some(presets::ZELLIJ_LAYER)
        })
    }

    fn bindings(&self) -> impl Iterator<Item = (&KeyBinding, &[Chord])> {
        self.source
            .bindings
            .iter()
            .zip(self.chords.iter().map(Vec::as_slice))
            .filter(|(_, chords)| !chords.is_empty())
    }
}

#[derive(Default)]
pub(crate) struct WorkspaceKeymap {
    keymap: Option<CompiledKeymap>,
    active: Vec<ActiveMode>,
    prefix: Vec<Stroke>,
    hint_due: Option<std::time::Instant>,
    force_hints: bool,
    held: HashSet<String>,
}

impl WorkspaceKeymap {
    pub(crate) fn command_shortcuts(&self) -> CommandShortcuts<'_> {
        let mut shortcuts = HashMap::new();
        let Some(keymap) = &self.keymap else {
            return CommandShortcuts(shortcuts);
        };
        for (binding, chords) in keymap.bindings() {
            if binding.mode.is_none() && binding.block_type.is_none() {
                shortcuts
                    .entry((binding.action.as_str(), shortcut_args(&binding.args)))
                    .or_insert(ShortcutLabel::Chords(chords));
            }
        }
        // client.keymap includes this client's effective block keys, including defaults
        // that are absent from the ordered list of explicit bindings.
        for action in &keymap.source.actions {
            for binding in &action.keys {
                if !binding.key.is_empty() {
                    shortcuts
                        .entry((action.name.as_str(), shortcut_args(&binding.args)))
                        .or_insert(ShortcutLabel::Block(&binding.key));
                }
            }
        }
        CommandShortcuts(shortcuts)
    }

    pub(crate) fn tab_shortcuts(&self, held: Modifiers) -> HashMap<i64, String> {
        let mut labels = HashMap::new();
        let Some(keymap) = &self.keymap else {
            return labels;
        };
        for (binding, chords) in keymap.bindings() {
            if let [chord] = chords
                && binding.mode.is_none()
                && binding.action == Builtin::TabGoto.id()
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

    pub(crate) fn mode_hint(
        &self,
        available: impl Fn(&str, &Value) -> bool,
    ) -> Option<(String, Vec<String>)> {
        let mode = self.active.last().filter(|m| !m.follows_copy)?;
        let keymap = self.keymap.as_ref()?;
        let from_zellij = keymap.has_zellij_mode(&mode.name);
        if let Some((badge, hints)) = presets::mode_banner(&mode.name, from_zellij) {
            return Some((
                badge.to_owned(),
                hints.iter().map(|s| (*s).to_owned()).collect(),
            ));
        }
        let mut keys = std::collections::BTreeMap::new();
        for (binding, _) in keymap.bindings() {
            if binding.mode.as_deref() == Some(mode.name.as_str())
                && (matches!(
                    Builtin::from_id(&binding.action),
                    Some(
                        Builtin::KeyForward
                            | Builtin::ModeEnter
                            | Builtin::ModeExit
                            | Builtin::ModeExitAll
                    )
                ) || available(&binding.action, &binding.args))
            {
                let key = &binding.keys[0];
                keys.entry(key).or_insert_with(|| {
                    if binding.keys.len() > 1 {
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
        let Some(keymap) = &self.keymap else {
            return Vec::new();
        };
        let mut next = std::collections::BTreeMap::new();
        for depth in (0..=self.active.len()).rev() {
            let mode = depth.checked_sub(1).map(|i| self.active[i].name.as_str());
            for (binding, chords) in keymap.bindings() {
                if binding.mode.as_deref() == mode
                    && binding.keys.len() > self.prefix.len()
                    && self
                        .prefix
                        .iter()
                        .zip(chords)
                        .all(|(stroke, key)| stroke.matches(key))
                    && available(&binding.action, &binding.args)
                {
                    let key = &binding.keys[self.prefix.len()];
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
    pub(crate) fn update(&mut self, response: &Option<Arc<ClientKeymap>>) -> bool {
        if match (self.snapshot(), response) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new) || old == new,
            (None, None) => true,
            _ => false,
        } {
            return false;
        }
        self.keymap = response.as_ref().map(|source| CompiledKeymap {
            source: Arc::clone(source),
            chords: source
                .bindings
                .iter()
                .map(|binding| binding.keys.iter().map(|key| Chord::parse(key)).collect())
                .collect(),
            repeating_actions: source
                .actions
                .iter()
                .filter(|a| a.repeats)
                .map(|a| a.name.clone())
                .collect(),
        });
        self.active.retain(|active| {
            response
                .as_ref()
                .is_some_and(|map| map.modes.iter().any(|mode| mode.name == active.name))
        });
        self.reset();
        true
    }

    pub(crate) fn snapshot(&self) -> Option<&Arc<ClientKeymap>> {
        self.keymap.as_ref().map(|map| &map.source)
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
        let keymap = self.keymap.as_ref()?;
        let stroke = Stroke::new(&event.keystroke, shift, us);
        if stroke.logical == "esc" && !self.prefix.is_empty() {
            self.reset();
            return Some(Shortcut::Consumed);
        }
        self.prefix.push(stroke);
        let found = keymap.bindings().find(|(binding, chords)| {
            binding.mode.as_deref() == Some(mode)
                && chords.len() >= self.prefix.len()
                && self
                    .prefix
                    .iter()
                    .zip(chords.iter())
                    .all(|(s, k)| s.matches(k))
        });
        if found.is_some_and(|(_, chords)| chords.len() > self.prefix.len()) {
            return Some(Shortcut::Consumed);
        }
        let incomplete = self.prefix.len() > 1;
        self.prefix.clear();
        // The first list match owns the key even if its arguments are invalid.
        match found {
            Some((binding, _)) => Some(
                ShortcutCandidate::from_binding(binding)
                    .map_or(Shortcut::Consumed, |(_, candidate)| {
                        candidate.into_shortcut()
                    }),
            ),
            None => incomplete.then_some(Shortcut::Consumed),
        }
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
        available: impl Fn(&ShortcutCandidate<'_>) -> bool,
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
        available: impl Fn(&ShortcutCandidate<'_>) -> bool,
    ) -> Option<Shortcut> {
        let keymap = self.keymap.as_ref()?;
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
            choice = keymap.bindings().find_map(|(binding, chords)| {
                if binding.mode.as_deref() != mode {
                    return None;
                }
                let matches = if let Some(owner) = binding.block_type.as_deref() {
                    Some(owner) == creator
                        && self.prefix.len() == 1
                        && self.prefix[0].matches_block_key(chords, &binding.keys, &event.keystroke)
                } else {
                    chords.len() >= self.prefix.len()
                        && self.prefix.iter().zip(chords).all(|(s, k)| s.matches(k))
                };
                if !matches {
                    return None;
                }
                let (command, candidate) = ShortcutCandidate::from_binding(binding)?;
                let forward = binding.block_type.is_none() && command == Some(Builtin::KeyForward);
                (forward || available(&candidate)).then_some((binding, command, candidate))
            });
            if choice.is_some() {
                break;
            }
            if let Some(mode) = mode {
                let from_zellij = keymap.has_zellij_mode(mode);
                if presets::is_passthrough_mode(mode, from_zellij) {
                    self.prefix.clear();
                    return None;
                }
                let declaration = keymap.source.modes.iter().find(|m| m.name == mode);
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
        let Some((binding, command, candidate)) = choice else {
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
        if command == Some(Builtin::KeyHintsShow) && self.prefix.len() > 1 {
            self.prefix.pop();
            self.force_hints = true;
            self.held.insert(id);
            return Some(Shortcut::Consumed);
        }
        self.prefix.clear();
        self.held.insert(id);
        if command == Some(Builtin::PaneCopy)
            && binding.mode.is_none()
            && binding.keys.len() == 1
            && forward_copy()
        {
            return Some(Shortcut::ForwardCopy);
        }
        if repeating
            && !command.is_some_and(Builtin::repeats)
            && !keymap.repeating_actions.contains(&binding.action)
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
                && !(command == Some(Builtin::ModeExit) && i + 1 == self.active.len())
            {
                self.active.remove(i);
            }
        }
        let result = match command {
            Some(Builtin::KeyForward) => Shortcut::Forward {
                prefix: binding.keys[..binding.keys.len() - 1].to_vec(),
            },
            Some(Builtin::ModeEnter) => {
                if let Some(name) = binding.args["name"].as_str()
                    && keymap.source.modes.iter().any(|m| m.name == name)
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
            Some(Builtin::ModeExit) => {
                self.active.pop();
                Shortcut::Consumed
            }
            Some(Builtin::ModeExitAll) => {
                self.active.clear();
                Shortcut::Consumed
            }
            _ => candidate.into_shortcut(),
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
    use rex_commands::{
        Command::Terminal,
        copy::{CopyAction, CopyCommand, Motion},
        files::{FileCommand, FileOperation},
        terminal::TerminalCommand::{self, CopyMode},
    };

    fn default_map() -> WorkspaceKeymap {
        let defaults = default_keymap_request().resolve_local();
        let mut map = WorkspaceKeymap::default();
        map.update(&Some(Arc::new(defaults)));
        map
    }

    fn keymap(value: Value) -> Option<Arc<ClientKeymap>> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn command_shortcuts_follow_merged_order_and_match_action_arguments() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings": [
            {"keys":["ctrl+f10"],"action":"client.tab.new","source":"recorded-shortcuts"},
            {"keys":["cmd+t"],"action":"client.tab.new","source":"default"},
            {"keys":["ctrl+b","[KeyC]"],"action":"session.switch","args":{}},
            {"keys":["super+[Digit3]"],"action":"client.tab.goto","args":{"index":3}},
            {"keys":["cmd+,"],"action":"client.settings"},
            {"keys":["f"],"action":"pane.copy_mode.find","mode":"copy_mode"}
        ]})));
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
            map.update(&keymap(
                json!({"bindings":[{"keys":[wire],"action":"demo.go","block_type":"demo"}]}),
            ));
            let mut event = key(input);
            event.keystroke.key_char = text.map(str::to_owned);
            let result =
                map.resolve_with_copy(&event, false, true, Some("demo"), || false, |_| true);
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
            map.update(&keymap(
                json!({"actions":[{"name":"action","keys":[{"key":key}]}]}),
            ));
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
        let snapshot = keymap(json!({"bindings":[
            {"keys":["ctrl+f"],"block_type":"demo","action":"demo.filter","args":{"scope":"all"}},
            {"keys":["ctrl+f"],"action":"client.find.open"}
        ]}));
        map.update(&snapshot);
        let rejected = &snapshot.as_ref().unwrap().bindings[0];
        let shortcut = map.resolve_with_copy(
            &key("ctrl-f"),
            false,
            true,
            Some("demo"),
            || false,
            |candidate| match candidate {
                ShortcutCandidate::Binding(binding) => {
                    assert!(std::ptr::eq(*binding, rejected));
                    false
                }
                ShortcutCandidate::Command(command) => {
                    matches!(command, Terminal(TerminalCommand::FindOpen))
                }
            },
        );
        assert_eq!(
            shortcut,
            Some(Shortcut::Command(Terminal(TerminalCommand::FindOpen)))
        );
    }

    #[test]
    fn block_keys_preserve_case_and_only_shadow_later_bindings_in_their_block() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({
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
        })));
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
                map.resolve_with_copy(&event, false, true, Some(creator), || false, |_| true);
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
        assert_eq!(
            resolve(key("ctrl-f"), None, "other"),
            Some(Shortcut::Command(Terminal(TerminalCommand::FindOpen)))
        );
    }

    fn press(map: &mut WorkspaceKeymap, event: &KeyDownEvent) -> Option<Shortcut> {
        let result = map.resolve(event, event.keystroke.modifiers.shift, true, |_| true);
        map.release(&event.keystroke);
        result
    }

    #[test]
    fn rex_merges_each_mac_terminal_shortcut_without_a_shadowing_binding() -> anyhow::Result<()> {
        use crate::workspace::workspace_worker::test_server::Server;
        let server = Server::start()?;
        let merged: ClientKeymap = serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "client.keymap",
            &serde_json::to_string(&default_keymap_request())?,
        ])?)?;
        for (trigger, chord) in [
            ("alt+left", "alt+b"),
            ("alt+right", "alt+f"),
            ("cmd+left", "ctrl+a"),
            ("cmd+right", "ctrl+e"),
            ("cmd+backspace", "ctrl+u"),
        ] {
            let mut matches = merged
                .bindings
                .iter()
                .filter(|binding| binding.mode.is_none() && binding.keys == [trigger]);
            let entry = matches
                .next()
                .unwrap_or_else(|| panic!("missing {trigger}"));
            assert_eq!(entry.action, "pane.send_key", "{trigger}");
            assert_eq!(entry.args["key"], chord, "{trigger}");
            assert!(matches.next().is_none(), "conflicting {trigger} binding");
        }
        Ok(())
    }

    #[test]
    fn send_key_and_prompt_defaults_resolve_to_mac_actions() {
        let mut map = default_map();
        for (chord, command) in [
            ("super-backspace", TerminalCommand::SendKey("ctrl+u".into())),
            ("super-left", TerminalCommand::SendKey("ctrl+a".into())),
            ("super-right", TerminalCommand::SendKey("ctrl+e".into())),
            ("alt-left", TerminalCommand::SendKey("alt+b".into())),
            ("alt-right", TerminalCommand::SendKey("alt+f".into())),
            ("super-up", TerminalCommand::JumpPrompt { previous: true }),
            (
                "super-down",
                TerminalCommand::JumpPrompt { previous: false },
            ),
        ] {
            assert_eq!(
                press(&mut map, &key(chord)),
                Some(Shortcut::Command(Terminal(command))),
                "{chord}"
            );
        }
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+l"],"action":"pane.send_key","args":{"key":"ctrl+l"}},
            {"keys":["ctrl+m"],"action":"pane.send_key","args":{"key":false}},
            {"keys":["ctrl+n"],"action":"pane.send_key"}
        ]})));
        assert_eq!(
            press(&mut map, &key("ctrl-l")),
            Some(Shortcut::Command(Terminal(TerminalCommand::SendKey(
                "ctrl+l".into()
            ))))
        );
        assert_eq!(
            press(&mut map, &key("ctrl-m")),
            Some(Shortcut::Command(Terminal(TerminalCommand::MissingKey)))
        );
        assert_eq!(
            press(&mut map, &key("ctrl-n")),
            Some(Shortcut::Command(Terminal(TerminalCommand::PromptForKey)))
        );
    }

    #[test]
    fn file_binding_checks_and_dispatches_the_same_host_path() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[{
            "keys":["ctrl+i"], "action":Builtin::PaneInsertPath.id(),
            "args":{"path":"./example.rs"}
        }]})));
        let expected = Command::File(FileCommand::Path {
            operation: FileOperation::InsertPath,
            path: Some("./example.rs".into()),
        });
        assert_eq!(
            map.resolve(&key("ctrl-i"), false, true, |candidate| {
                matches!(candidate, ShortcutCandidate::Command(command) if command == &expected)
            }),
            Some(Shortcut::Command(expected))
        );
    }

    #[test]
    fn malformed_host_binding_reports_the_error_only_in_a_writable_window() {
        use rex_commands::host::HostCommand;
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+f"],"action":"session.new.on_host","args":{"host":null}},
            {"keys":["ctrl+f"],"action":"client.find.open"}
        ]})));
        let event = key("ctrl-f");
        let read_only = map.resolve(&event, false, true, |candidate| match candidate {
            ShortcutCandidate::Command(Command::Host(command)) => command.allowed_in_read_only(),
            _ => true,
        });
        assert_eq!(
            read_only,
            Some(Shortcut::Command(Terminal(TerminalCommand::FindOpen)))
        );
        map.release(&event.keystroke);
        assert!(matches!(
            press(&mut map, &event),
            Some(Shortcut::Command(Command::Host(HostCommand::NewSession {
                target: Err(message), ..
            }))) if message == "Choose a remote host"
        ));
    }

    #[test]
    fn invalid_scroll_counts_do_not_shadow_valid_bindings() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"keys":["j"],"action":"client.scroll.lines","args":{"count":0.5}},
            {"keys":["j"],"action":"client.scroll.pages","args":{"count":0.5}}
        ]})));
        let mut event = key("j");
        event.is_held = true;
        assert_eq!(
            press(&mut map, &event),
            Some(Shortcut::Command(Terminal(TerminalCommand::ScrollPages(
                0.5
            ))))
        );
    }

    #[test]
    fn invalid_list_bindings_consume_the_key_before_other_bindings_or_text_input() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"mode":"palette","keys":["j"],"action":"client.scroll.pages","args":{"count":"bad"}},
            {"mode":"palette","keys":["j"],"action":"client.scroll.lines","args":{"count":2}},
            {"mode":"palette","keys":["k"],"action":"client.scroll.lines","args":{"count":0.5}},
            {"mode":"palette","keys":["l"],"action":"client.scroll.lines","args":{"count":2}}
        ]})));
        for input in ["j", "k"] {
            assert_eq!(
                map.list_binding("palette", &key(input), false, true),
                Some(Shortcut::Consumed),
                "{input}"
            );
        }
        assert_eq!(
            map.list_binding("palette", &key("l"), false, true),
            Some(Shortcut::Command(Terminal(TerminalCommand::ScrollLines(2))))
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
        let mut map = default_map();
        assert_eq!(
            press(&mut map, &key("super-3")),
            Some(Shortcut::Perform {
                action: "client.tab.goto".into(),
                args: json!({"index":3}),
            })
        );
        let copy = key("ctrl-c");
        assert_eq!(
            map.resolve(&copy, false, true, |shortcut| !matches!(
                shortcut,
                ShortcutCandidate::Command(Terminal(TerminalCommand::Copy))
            )),
            None
        );
        assert_eq!(
            press(&mut map, &copy),
            Some(Shortcut::Command(Terminal(TerminalCommand::Copy)))
        );
        assert_eq!(
            press(&mut map, &key("ctrl-v")),
            Some(Shortcut::Command(Terminal(TerminalCommand::Paste)))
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
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+shift+t"],"action":"pane.copy"},
            {"keys":["ctrl+shift+t"],"action":"client.tab.new"},
            {"keys":["ctrl+c"],"action":"pane.copy"},
            {"keys":["ctrl+g","c"],"action":"pane.copy"}
        ]})));
        for source in ["ctrl-shift-t", "ctrl-c"] {
            let event = key(source);
            assert_eq!(
                map.resolve_with_copy(&event, false, true, None, || true, |_| true),
                Some(Shortcut::ForwardCopy)
            );
            map.release(&event.keystroke);
            assert_eq!(
                press(&mut map, &event),
                Some(Shortcut::Command(Terminal(TerminalCommand::Copy)))
            );
        }
        assert_eq!(press(&mut map, &key("ctrl-g")), Some(Shortcut::Consumed));
        assert_eq!(
            map.resolve_with_copy(&key("c"), false, true, None, || true, |_| true),
            Some(Shortcut::Command(Terminal(TerminalCommand::Copy)))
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
        let data = keymap(data);
        assert!(map.update(&data));
        let enter = key("super-d");
        assert_eq!(
            map.resolve(&enter, false, true, |shortcut| {
                !matches!(shortcut, ShortcutCandidate::Binding(binding) if binding.action == "unavailable")
            }),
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
        // Reusing a snapshot and receiving an identical refresh both keep the prefix.
        assert!(Arc::ptr_eq(map.snapshot().unwrap(), data.as_ref().unwrap()));
        assert!(!map.update(&data));
        let refreshed = data.as_deref().cloned().map(Arc::new);
        assert!(!map.update(&refreshed));
        assert_eq!(
            press(&mut map, &key("x")),
            Some(Shortcut::Forward {
                prefix: vec!["ctrl+b".into()]
            })
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("escape")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("x")), None);
        map.update(&keymap(json!({"bindings": []})));
        assert_eq!(press(&mut map, &key("super-d")), None);
    }

    #[test]
    fn list_bindings_are_local_to_the_open_list_and_leave_search_typing_alone() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"mode":"palette", "keys":["j"],"action":"client.list.next"},
            {"mode":"activity", "keys":["k"],"action":"client.list.previous"},
            {"keys":["j"],"action":"pane.close"}
        ]})));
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
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+b","h"],"action":"client.key_hints.show"},
            {"keys":["ctrl+b","x"],"action":"pane.close"}
        ]})));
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
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+b","h"],"action":"pane.zoom"},
            {"keys":["ctrl+b","z","u"],"action":"pane.focus.up"},
            {"keys":["ctrl+b","q"],"action":"pane.close"}
        ]})));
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
        let run = |command| {
            Some(Shortcut::Command(Terminal(CopyMode(CopyAction::Run {
                command,
                count: None,
            }))))
        };
        let mut map = default_map();
        assert_eq!(press(&mut map, &key("h")), None);
        assert_eq!(
            press(&mut map, &key("super-shift-c")),
            run(CopyCommand::Enter)
        );
        map.set_copy_mode(true);
        let mut left = key("h");
        for held in [false, true] {
            left.is_held = held;
            assert_eq!(
                press(&mut map, &left),
                run(CopyCommand::Move {
                    motion: Motion::Left,
                    extend: false,
                })
            );
        }
        assert_eq!(press(&mut map, &key("x")), Some(Shortcut::Consumed));
        let mut zero = key("0");
        let zero_count = Terminal(CopyMode(CopyAction::Count(Some(0))));
        assert_eq!(
            map.resolve(&zero, false, true, |shortcut| {
                !matches!(shortcut, ShortcutCandidate::Command(command) if command == &zero_count)
            }),
            run(CopyCommand::Move {
                motion: Motion::LineStart,
                extend: false,
            })
        );
        map.release(&zero.keystroke);
        assert_eq!(press(&mut map, &zero), Some(Shortcut::Command(zero_count)));
        zero.is_held = true;
        assert_eq!(press(&mut map, &zero), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("escape")), run(CopyCommand::Exit));
        map.set_copy_mode(false);
        assert_eq!(press(&mut map, &key("h")), None);
    }

    #[test]
    fn invalid_copy_digit_can_fall_through_without_becoming_zero() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"mode":COPY_MODE, "keys":["q"], "action":Builtin::PaneCopyModeCount.id(), "args":{"digit":10}},
            {"mode":COPY_MODE, "keys":["q"], "action":Builtin::PaneCopyModeExit.id()}
        ]})));
        map.set_copy_mode(true);
        let quit = key("q");
        let invalid = Shortcut::Command(Terminal(CopyMode(CopyAction::Count(None))));
        assert_eq!(press(&mut map, &quit), Some(invalid));
        assert_eq!(
            map.resolve(&quit, false, true, |shortcut| {
                !matches!(
                    shortcut,
                    ShortcutCandidate::Command(Terminal(CopyMode(CopyAction::Count(None))))
                )
            }),
            Some(Shortcut::Command(Terminal(CopyMode(CopyAction::Run {
                command: CopyCommand::Exit,
                count: None,
            }))))
        );
    }

    #[test]
    fn tmux_and_zellij_presets_merge_cleanly_with_super_defaults() -> anyhow::Result<()> {
        use crate::workspace::workspace_worker::test_server::Server;
        use rex_commands::{
            Command::Float,
            direction::Direction,
            floating::{Adjustment, FloatCommand},
        };
        let server = Server::start()?;
        let merge = |preset: KeybindPreset| -> anyhow::Result<Arc<ClientKeymap>> {
            let merged: ClientKeymap = serde_json::from_str(&server.rex(&[
                "api",
                "call",
                "client.keymap",
                &serde_json::to_string(&keymap_request(preset))?,
            ])?)?;
            assert!(
                merged.diagnostics.is_empty(),
                "unexpected diagnostics for {preset:?}: {:?}",
                merged.diagnostics
            );
            Ok(Arc::new(merged))
        };

        // tmux preset: Ctrl+B sequences alongside Super defaults.
        let mut map = WorkspaceKeymap::default();
        map.update(&Some(merge(KeybindPreset::Tmux)?));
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
            Some(Shortcut::Command(Terminal(TerminalCommand::SendKey(
                "ctrl+b".into()
            ))))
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
        map.update(&Some(merge(KeybindPreset::Zellij)?));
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
            map.resolve(&alt_f, false, true, |shortcut| {
                !matches!(
                    shortcut,
                    ShortcutCandidate::Command(Float(FloatCommand::MinimizeAll))
                )
            }),
            Some(Shortcut::Command(Float(FloatCommand::New)))
        );
        map.release(&alt_f.keystroke);
        assert_eq!(
            press(&mut map, &key("alt-f")),
            Some(Shortcut::Command(Float(FloatCommand::MinimizeAll)))
        );

        // Restricted availability (e.g. Find bar) does not trigger Zellij mode entry.
        let ctrl_p = key("ctrl-p");
        assert_eq!(
            map.resolve(&ctrl_p, false, true, |shortcut| {
                matches!(
                    shortcut,
                    ShortcutCandidate::Command(Terminal(TerminalCommand::FindNext { .. }))
                )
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
        let resize = Some(Shortcut::Command(Float(FloatCommand::Adjust {
            direction: Direction::Right,
            pixels: 5.,
            operation: Adjustment::Resize { percent: Some(5.) },
        })));
        assert_eq!(map.resolve(&held_l, false, true, |_| true), resize);
        held_l.is_held = true;
        assert_eq!(map.resolve(&held_l, false, true, |_| true), resize);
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
        map.update(&Some(merge(KeybindPreset::Default)?));
        assert!(map.mode_hint(|_, _| true).is_none());
        assert_eq!(press(&mut map, &key("ctrl-p")), None);
        Ok(())
    }
}
