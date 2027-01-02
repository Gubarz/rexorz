//! Desktop actions advertised to Rex and the local shortcut and command pickers.
pub(crate) mod automation;
pub(crate) mod presets;
#[cfg(test)]
mod tests;

use crate::config::preferences::Preferences;
use rex_api::workspace::keymap::{
    ActionDecl, ClientKeymap, KeyBinding, KeyMode, KeymapLayer, KeymapRequest,
};
use rex_commands::Builtin;
use rex_config::{options, preferences::KeybindPreset};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::OnceLock};

pub(crate) const COPY_MODE: &str = "copy_mode";

pub(crate) fn action_title(name: &str) -> Option<&'static str> {
    Builtin::from_id(name)
        .map(Builtin::title)
        .or_else(|| {
            options::all()
                .find(|spec| spec.id == name)
                .map(|spec| spec.title)
        })
        .or_else(|| automation::all().find_map(|(id, title, _)| (id == name).then_some(title)))
}

pub(crate) fn automation_action(name: &str) -> bool {
    automation::all().any(|(id, _, _)| id == name)
}

pub(crate) fn palette_settings(
    prefs: &Preferences,
) -> impl Iterator<Item = &'static options::Spec> {
    options::all().filter(move |spec| spec.field.is_some() || prefs.shows_option(spec))
}

pub(crate) fn in_shortcut_settings(action: &ActionDecl) -> bool {
    let id = action.name.as_str();
    !automation_action(id)
        && id != crate::config::custom_actions::ACTION
        && (!id.starts_with("pane.copy_mode.") || id == Builtin::PaneCopyModeEnter.id())
        && !action.requires_args()
}

pub(crate) fn action_declarations(keymap: &ClientKeymap) -> BTreeMap<&str, &ActionDecl> {
    let mut declarations = BTreeMap::new();
    for action in builtin_actions().iter().chain(&keymap.actions) {
        declarations.entry(action.name.as_str()).or_insert(action);
    }
    declarations
}

pub(crate) fn declares_client_action(name: &str) -> bool {
    action_title(name).is_some()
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
        if let Some(schema) = command.schema() {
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
            #[cfg(target_os = "linux")]
            Builtin::UpdateSetAutomation => action.args = update_schema("level", &LEVELS),
            #[cfg(target_os = "linux")]
            Builtin::UpdateSetChannel => action.args = update_schema("channel", &CHANNELS),
            _ => {}
        }
        actions.push(action);
    }
    for spec in options::all() {
        let mut action = ActionDecl::client(spec.id, spec.title);
        action.args = spec.schema();
        action.description = Some(spec.action_description().into());
        actions.push(action);
    }
    for (name, title, schema) in automation::all() {
        let mut action = ActionDecl::client(name, title);
        action.args = schema.args();
        actions.push(action);
    }
    actions
}

#[cfg(target_os = "linux")]
pub(crate) const LEVELS: [&str; 3] = ["notify", "download", "install"];
#[cfg(target_os = "linux")]
pub(crate) const CHANNELS: [&str; 2] = ["preview", "snapshot"];

#[cfg(target_os = "linux")]
fn update_schema(field: &str, allowed: &[&str]) -> Value {
    json!({"type":"object","properties":{(field):{"type":"string","enum":allowed}},
           "required":[field],"additionalProperties":false})
}

fn theme_import_schema() -> Value {
    let rgb = json!({"type":"string","pattern":"^#?[0-9a-fA-F]{6}$"});
    let Some(spec) = options::find(options::appearance::BORDER_COLOR) else {
        unreachable!("the appearance catalog defines the border color setting");
    };
    let border = spec.schema()["properties"]["value"].clone();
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
