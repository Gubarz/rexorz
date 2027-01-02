//! Automation-only actions, in registration order.
use crate::{config::agent_skills, plugins::config::BarPreset};
use serde_json::{Value, json};

type Action = (&'static str, &'static str, Schema);

#[derive(Clone, Copy)]
pub(crate) enum Schema {
    SettingsGet,
    SettingsSet,
    Shortcut(Shortcut),
    PluginsList,
    PluginConfigure,
    PluginEnable,
    PluginInstall,
    BarsSet,
    Skill,
    Empty,
    Id,
    LayoutCreate,
    LayoutUpdate,
    LayoutAssign,
    ActionCreate,
    ActionUpdate,
}

const SETTINGS: &[Action] = &[
    (
        "client.settings.get",
        "Read App Settings",
        Schema::SettingsGet,
    ),
    (
        "client.settings.set",
        "Change App Settings",
        Schema::SettingsSet,
    ),
];

pub(crate) const SHORTCUTS: &[Action] = &[
    (
        "client.shortcuts.get",
        "Read Keyboard Shortcuts",
        Schema::Shortcut(Shortcut::Get),
    ),
    (
        "client.shortcuts.set",
        "Set Keyboard Shortcut",
        Schema::Shortcut(Shortcut::Set),
    ),
    (
        "client.shortcuts.remove",
        "Remove Keyboard Shortcut",
        Schema::Shortcut(Shortcut::Remove),
    ),
    (
        "client.shortcuts.reset",
        "Reset Keyboard Shortcuts",
        Schema::Shortcut(Shortcut::Reset),
    ),
];

pub(crate) const PLUGINS: &[Action] = &[
    (
        "client.plugins.list",
        "Read Plugin Settings",
        Schema::PluginsList,
    ),
    (
        "client.plugins.configure",
        "Configure Plugin",
        Schema::PluginConfigure,
    ),
    (
        "client.plugins.enable",
        "Enable or Disable Plugin",
        Schema::PluginEnable,
    ),
    (
        "client.plugins.install",
        "Install Plugin",
        Schema::PluginInstall,
    ),
    (
        "client.bars.get",
        "Read Toolbar and Status Bars",
        Schema::Empty,
    ),
    (
        "client.bars.set",
        "Set Toolbar and Status Bars",
        Schema::BarsSet,
    ),
];

pub(crate) const DOCUMENTS: &[Action] = &[
    ("client.layout.list", "List Saved Layouts", Schema::Empty),
    ("client.layout.get", "Read Saved Layout", Schema::Id),
    (
        "client.layout.create",
        "Create Saved Layout",
        Schema::LayoutCreate,
    ),
    (
        "client.layout.update",
        "Update Saved Layout",
        Schema::LayoutUpdate,
    ),
    ("client.layout.delete", "Delete Saved Layout", Schema::Id),
    (
        "client.layout.assign",
        "Assign Default Layout",
        Schema::LayoutAssign,
    ),
    (
        "client.custom_action.list",
        "List Custom Actions",
        Schema::Empty,
    ),
    ("client.custom_action.get", "Read Custom Action", Schema::Id),
    (
        "client.custom_action.create",
        "Create Custom Action",
        Schema::ActionCreate,
    ),
    (
        "client.custom_action.update",
        "Update Custom Action",
        Schema::ActionUpdate,
    ),
    (
        "client.custom_action.delete",
        "Delete Custom Action",
        Schema::Id,
    ),
];

pub(super) fn all() -> impl Iterator<Item = Action> {
    SETTINGS
        .iter()
        .chain(SHORTCUTS)
        .chain(PLUGINS)
        .copied()
        .chain(
            agent_skills::ACTIONS
                .iter()
                .map(|&(id, title, _)| (id, title, Schema::Skill)),
        )
        .chain(DOCUMENTS.iter().copied())
}

impl Schema {
    pub(super) fn args(self) -> Value {
        let id = json!({"type":"string","minLength":1});
        let (properties, required) = match self {
            Self::Skill => {
                return json!({"type":"object","additionalProperties":false,"properties":{}});
            }
            Self::SettingsGet => {
                return json!({
                    "type":"object", "additionalProperties":false,
                    "properties":{
                        "names":{"type":"array","items":{"type":"string"},"description":"Setting action IDs to read. Omit to read all app settings."},
                        "include_choices":{"type":"boolean","default":false,"description":"Include available theme IDs and installed font families."}
                    },
                    "examples":[{"names":["client.setting.interface.window.sidebar_state"]}]
                });
            }
            Self::SettingsSet => {
                return json!({
                    "type":"object", "additionalProperties":false, "required":["values"],
                    "properties":{"values":{"type":"object","minProperties":1,"description":"Map setting action IDs to typed values. Values are validated before writing. Returns saved settings after persistence."}},
                    "examples":[{"values":{"client.setting.interface.window.sidebar_state":"lastState"}}]
                });
            }
            Self::Shortcut(operation) => return shortcut_schema(operation),
            Self::PluginsList => (json!({"id":id}), vec![]),
            Self::PluginConfigure => (
                json!({"id":id,"values":{"type":"object","description":"Typed values keyed by the settings returned by client.plugins.list."}}),
                vec!["id", "values"],
            ),
            Self::PluginEnable => (
                json!({"id":id,"enabled":{"type":"boolean"}}),
                vec!["id", "enabled"],
            ),
            Self::PluginInstall => (
                json!({"path":{"type":"string","minLength":1,"description":"Plugin directory on the client machine."},"replace":{"type":"boolean","default":false}}),
                vec!["path"],
            ),
            Self::Empty => (json!({}), vec![]),
            Self::BarsSet => {
                return json!({
                    "type":"object","additionalProperties":false,
                    "properties":{
                        "preset":{"type":"string","enum":BarPreset::ALL},
                        "config":{"type":"object","description":"Bars configuration returned by client.bars.get, including top_bar, bottom_bar and hide_default_toolbar."}
                    },
                    "oneOf":[{"required":["preset"]},{"required":["config"]}]
                });
            }
            Self::Id => (json!({"id":id}), vec!["id"]),
            Self::LayoutCreate => (
                json!({"template":{"$ref":"#/$defs/template"}}),
                vec!["template"],
            ),
            Self::LayoutUpdate => (
                json!({"id":id,"template":{"$ref":"#/$defs/template","description":"Complete replacement template. Its ID must match id."}}),
                vec!["id", "template"],
            ),
            Self::LayoutAssign => (
                json!({
                    "host":{"type":["string","null"],"description":"Host label/address, or local. Omit or use null for the global default."},
                    "id":{"type":["string","null"],"description":"Saved layout ID, or null to restore the standard/inherited default."}
                }),
                vec!["id"],
            ),
            Self::ActionCreate => (json!({"action":{"$ref":"#/$defs/action"}}), vec!["action"]),
            Self::ActionUpdate => (
                json!({"id":id,"action":{"$ref":"#/$defs/action","description":"Complete replacement action. A changed action ID also clears shortcuts for the old ID."}}),
                vec!["id", "action"],
            ),
        };
        let mut schema = json!({"type":"object","properties":properties,"required":required,"additionalProperties":false});
        if matches!(self, Self::LayoutCreate | Self::LayoutUpdate) {
            schema["$defs"] = layout_definitions();
            schema["examples"] = json!([{
                "template":{"id":"work","name":"Work","tabs":[{"root":{"type":"pane","focus":true}}]}
            }]);
            if matches!(self, Self::LayoutUpdate) {
                schema["examples"][0]["id"] = json!("work");
            }
        }
        if matches!(self, Self::ActionCreate | Self::ActionUpdate) {
            schema["$defs"] = action_definitions();
            schema["examples"] = json!([{
                "action":{"id":"status","title":"Git Status","command":["git","status"],"placement":{"kind":"tab"}}
            }]);
            if matches!(self, Self::ActionUpdate) {
                schema["examples"][0]["id"] = json!("status");
            }
        }
        schema
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Shortcut {
    Get,
    Set,
    Remove,
    Reset,
}

fn shortcut_schema(operation: Shortcut) -> Value {
    let mut properties = json!({
        "action":{"type":"string","minLength":1,"description":"Action ID from client.shortcuts.get."},
        "args":{"type":"object","description":"Arguments identifying the action's shortcut variant."},
        "mode":{"type":"string","enum":["default","copy"],"default":"default"},
        "original_keys":{"type":"array","items":{"type":"string"},"minItems":1,
            "description":"For copy mode, original_keys from client.shortcuts.get identifies the binding."}
    });
    let required = match operation {
        Shortcut::Get => {
            return json!({"type":"object","additionalProperties":false,
                "properties":{"action":properties["action"]}});
        }
        Shortcut::Set => {
            properties["keys"] = json!({"type":"array","items":{"type":"string","minLength":1},"minItems":1,
                "description":"Ordered chord sequence, for example [\"ctrl+shift+n\"]. Conflicts are displaced as in Settings."});
            properties["previous_keys"] = json!({"type":"array","items":{"type":"string","minLength":1},"minItems":1,
                "description":"The existing default-mode binding to replace. Omit to add a binding."});
            vec!["action", "keys"]
        }
        Shortcut::Remove => {
            properties["keys"] = json!({"type":"array","items":{"type":"string","minLength":1},"minItems":1,
                "description":"Default-mode binding to remove. Copy mode uses original_keys."});
            vec!["action"]
        }
        Shortcut::Reset => Vec::new(),
    };
    json!({"type":"object","additionalProperties":false,
        "description":if matches!(operation, Shortcut::Reset) {
            "Restore one action's recorded shortcuts, or omit action to restore all recorded shortcuts."
        } else { "Persist shortcut changes using the same collision handling as Settings." },
        "properties":properties,"required":required})
}

fn layout_definitions() -> Value {
    json!({
        "template":{
            "type":"object","additionalProperties":false,"required":["name","tabs"],
            "properties":{
                "id":{"type":"string","description":"Stable ID. Generated when omitted on create; preserved on update."},
                "name":{"type":"string","minLength":1,"maxLength":128},
                "session_label":{"type":["string","null"]},"active_tab":{"type":["integer","null"],"minimum":0},
                "tabs":{"type":"array","minItems":1,"items":{
                    "type":"object","additionalProperties":false,"required":["root"],
                    "properties":{
                        "label":{"type":["string","null"]},"root":{"$ref":"#/$defs/node"},
                        "floats":{"type":"array","items":{
                            "type":"object","additionalProperties":false,"required":["bounds","root"],
                            "properties":{"bounds":{"type":"array","items":{"type":"number","minimum":0,"maximum":1},"minItems":4,"maxItems":4},"minimized":{"type":"boolean"},"root":{"$ref":"#/$defs/node"}}
                        }}
                    }
                }}
            }
        },
        "node":{"oneOf":[
            {"type":"object","additionalProperties":false,"required":["type"],"properties":{
                "type":{"const":"pane"},"label":{"type":["string","null"]},
                "flavor":{"type":"string","description":"Defaults to com.superlogical.terminal.shell."},
                "cwd":{"type":["string","null"]},"command":{"type":["array","null"],"items":{"type":"string"}},
                "shell":{"type":["string","null"]},"initial_input":{"type":["string","null"]},"env":{"type":["object","null"]},"focus":{"type":"boolean"}
            }},
            {"type":"object","additionalProperties":false,"required":["type","direction","ratio","before","after"],"properties":{
                "type":{"const":"split"},"direction":{"enum":["horizontal","vertical"]},"ratio":{"type":"number","exclusiveMinimum":0,"exclusiveMaximum":1},
                "before":{"$ref":"#/$defs/node"},"after":{"$ref":"#/$defs/node"}
            }}
        ]}
    })
}

fn action_definitions() -> Value {
    json!({"action":{
        "type":"object","additionalProperties":false,"required":["id","title"],
        "properties":{
            "id":{"type":"string","minLength":1,"maxLength":100},"title":{"type":"string","minLength":1},"label":{"type":["string","null"]},
            "command":{"type":"array","items":{"type":"string"}},"env":{"type":"object"},
            "lua":{"type":["string","null"],"description":"Lua workflow source; use this or command, not both."},
            "placement":{"oneOf":[
                {"type":"object","required":["kind","bounds"],"additionalProperties":false,"properties":{"kind":{"const":"floating"},"bounds":{"type":"array","items":{"type":"number","minimum":0,"maximum":1},"minItems":4,"maxItems":4}}},
                {"type":"object","required":["kind","direction","side","ratio"],"additionalProperties":false,"properties":{"kind":{"const":"split"},"direction":{"enum":["horizontal","vertical"]},"side":{"enum":["before","after"]},"ratio":{"type":"number","minimum":0.05,"maximum":0.95}}},
                {"type":"object","required":["kind"],"additionalProperties":false,"properties":{"kind":{"const":"tab"}}}
            ]},
            "shell":{"type":"string","description":"Empty uses the default shell, none bypasses it, or supply a custom shell."},
            "cwd":{"oneOf":[{"enum":["inherit","home"]},{"type":"object","additionalProperties":false,"required":["path"],"properties":{"path":{"type":"string"}}}]},
            "capture":{"enum":["output_file","screen_output","visible_screen","static_template","none"]},"template":{"type":["string","null"]},
            "target":{"oneOf":[{"enum":["prior","active"]},{"type":"object","additionalProperties":false,"required":["pane_label"],"properties":{"pane_label":{"type":"string"}}}]},
            "paste_mode":{"enum":["bracketed","raw"]},"submit":{"type":"boolean"},"trim_trailing_newline":{"type":"boolean"},"on_nonzero_exit":{"enum":["ignore","keep_open","send"]}
        }
    }})
}
