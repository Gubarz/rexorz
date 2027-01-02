use super::*;
use crate::config::shortcuts::{self, Edit, KeymapSnapshot};
use anyhow::{Context as _, Result, ensure};
use rex_api::workspace::{
    chord::same_chord,
    keymap::{ClientKeymap, shortcut_args},
};
use serde::Deserialize;

mod plugins;

const ACTIONS: &[(&str, &str)] = &[
    ("client.shortcuts.get", "Read Keyboard Shortcuts"),
    ("client.shortcuts.set", "Set Keyboard Shortcut"),
    ("client.shortcuts.remove", "Remove Keyboard Shortcut"),
    ("client.shortcuts.reset", "Reset Keyboard Shortcuts"),
];

pub(crate) fn catalog() -> impl Iterator<Item = (&'static str, &'static str)> {
    ACTIONS.iter().chain(plugins::ACTIONS).copied()
}

pub(crate) fn config_action_schema(name: &str) -> Option<Value> {
    let mut properties = json!({
        "action":{"type":"string","minLength":1,"description":"Action ID from client.shortcuts.get."},
        "args":{"type":"object","description":"Arguments identifying the action's shortcut variant."},
        "mode":{"type":"string","enum":["default","copy"],"default":"default"},
        "original_keys":{"type":"array","items":{"type":"string"},"minItems":1,
            "description":"For copy mode, original_keys from client.shortcuts.get identifies the binding."}
    });
    let required = match name {
        "client.shortcuts.get" => {
            return Some(json!({"type":"object","additionalProperties":false,
                "properties":{"action":properties["action"]}}));
        }
        "client.shortcuts.set" => {
            properties["keys"] = json!({"type":"array","items":{"type":"string","minLength":1},"minItems":1,
                "description":"Ordered chord sequence, for example [\"ctrl+shift+n\"]. Conflicts are displaced as in Settings."});
            properties["previous_keys"] = json!({"type":"array","items":{"type":"string","minLength":1},"minItems":1,
                "description":"The existing default-mode binding to replace. Omit to add a binding."});
            vec!["action", "keys"]
        }
        "client.shortcuts.remove" => {
            properties["keys"] = json!({"type":"array","items":{"type":"string","minLength":1},"minItems":1,
                "description":"Default-mode binding to remove. Copy mode uses original_keys."});
            vec!["action"]
        }
        "client.shortcuts.reset" => Vec::new(),
        _ => return plugins::schema(name),
    };
    Some(json!({"type":"object","additionalProperties":false,
        "description":if name == "client.shortcuts.reset" {
            "Restore one action's recorded shortcuts, or omit action to restore all recorded shortcuts."
        } else { "Persist shortcut changes using the same collision handling as Settings." },
        "properties":properties,"required":required}))
}

pub(super) struct ConfigReply(Option<(WorkspaceCommands, String)>);

impl ConfigReply {
    pub(super) fn take(ui: &mut WorkspaceUi) -> Self {
        Self(ui.external_call.take().and_then(|request| {
            ui.connection
                .session
                .commands
                .clone()
                .map(|commands| (commands, request.call_id))
        }))
    }

    pub(super) fn finish(
        self,
        ui: &mut WorkspaceUi,
        result: Result<Value>,
        cx: &mut Context<WorkspaceUi>,
    ) {
        let error = result.as_ref().err().map(|error| format!("{error:#}"));
        if let Some((commands, call)) = self.0 {
            let response =
                result.map_err(|_| ("configuration", error.as_deref().unwrap_or_default()));
            let _ = commands.reply_perform(call, response);
        }
        if let Some(error) = error {
            ui.connection.session.notice = Some(error);
            cx.notify();
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Default,
    Copy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ShortcutChange {
    action: Option<String>,
    #[serde(default)]
    args: Value,
    #[serde(default)]
    mode: Mode,
    keys: Option<Vec<String>>,
    previous_keys: Option<Vec<String>>,
    original_keys: Option<Vec<String>>,
}

fn shortcut_edit(
    operation: &str,
    input: &ShortcutChange,
    keymap: &ClientKeymap,
    cx: &gpui::App,
) -> Result<Edit> {
    let Some(action) = input.action.as_deref().filter(|action| !action.is_empty()) else {
        ensure!(operation == "client.shortcuts.reset", "action is required");
        ensure!(input.action.is_none(), "action must not be empty");
        ensure!(
            input.args.is_null()
                && input.keys.is_none()
                && input.previous_keys.is_none()
                && input.original_keys.is_none()
                && matches!(input.mode, Mode::Default),
            "Provide action when specifying shortcut parameters"
        );
        return Ok(Edit::ResetAll);
    };
    let original = if matches!(input.mode, Mode::Copy) {
        let matching: Vec<_> = shortcuts::copy_rows(keymap, cx)
            .into_iter()
            .filter(|row| {
                row.original.action == action
                    && shortcut_args(&row.original.args) == shortcut_args(&input.args)
                    && input
                        .original_keys
                        .as_ref()
                        .is_none_or(|keys| same_chord(keys, &row.original.keys))
            })
            .collect();
        ensure!(
            matching.len() == 1,
            "Use original_keys to identify one copy-mode binding"
        );
        matching.into_iter().next().map(|row| row.original)
    } else {
        None
    };
    let change = match operation {
        "client.shortcuts.set" => shortcuts::BindingChange::Assign {
            keys: input.keys.clone().context("keys is required")?,
            previous: input.previous_keys.clone(),
        },
        "client.shortcuts.remove" => shortcuts::BindingChange::Remove(if original.is_some() {
            Vec::new()
        } else {
            input.keys.clone().context("keys is required")?
        }),
        _ => shortcuts::BindingChange::Reset,
    };
    shortcuts::prepare_edit(action, &input.args, original, change, keymap, cx)
}

fn recorded_overrides(cx: &gpui::App) -> Option<Vec<Value>> {
    let layers = &cx.try_global::<shortcuts::Changed>()?.0;
    // Automation always exposes both lists, even when the Rex request omits them.
    (!layers.is_empty()).then(|| {
        layers
            .iter()
            .map(|layer| {
                json!({"name":layer.name,"bindings":layer.bindings,"removals":layer.removals})
            })
            .collect()
    })
}

fn snapshot(owner: gpui::EntityId, filter: Option<&str>, cx: &gpui::App) -> Value {
    let prefs = cx.global::<Preferences>();
    let keymap = KeymapSnapshot::current(owner, prefs.client.keybind_preset, cx);
    let bindings: Vec<_> = keymap
        .bindings
        .iter()
        .filter(|entry| filter.is_none_or(|action| entry.action == action))
        .collect();
    let declarations = shortcuts::action_declarations(&keymap);
    let actions: Vec<_> = declarations
        .into_values()
        .filter(|entry| filter.is_none_or(|action| entry.name == action))
        .collect();
    let copy_mode: Vec<_> = shortcuts::copy_rows(&keymap, cx)
        .into_iter()
        .filter(|row| filter.is_none_or(|action| row.original.action == action))
        .map(|row| {
            json!({"action":row.original.action,"args":row.original.args,
            "original_keys":row.original.keys,"keys":row.keys,"modified":row.modified})
        })
        .collect();
    json!({"preset":prefs.client.keybind_preset,"actions":actions,"bindings":bindings,
        "copy_mode":copy_mode,"overrides":recorded_overrides(cx)})
}

impl WorkspaceUi {
    pub(super) fn perform_config_action(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !ACTIONS.iter().any(|(name, _)| *name == action) {
            return self.perform_plugin_config(action, args, window, cx);
        }
        let reply = ConfigReply::take(self);
        if action == "client.shortcuts.get" {
            let result = (|| {
                ensure!(
                    args.get("action").is_none_or(Value::is_string),
                    "action must be a string"
                );
                Ok(snapshot(cx.entity_id(), args["action"].as_str(), cx))
            })();
            reply.finish(self, result, cx);
            return true;
        }
        let outcome: Result<_> = (|| {
            let input: ShortcutChange = serde_json::from_value(args.clone())?;
            let keymap = KeymapSnapshot::current(
                cx.entity_id(),
                cx.global::<Preferences>().client.keybind_preset,
                cx,
            );
            let edit = shortcut_edit(action, &input, &keymap, cx)?;
            Ok((input, edit))
        })();
        let (input, edit) = match outcome {
            Ok(input) => input,
            Err(error) => {
                reply.finish(self, Err(error), cx);
                return true;
            }
        };
        let target = input.action.unwrap_or_default();
        let save = shortcuts::save_background(target.clone(), input.args, edit, cx);
        cx.spawn(async move |view, cx| {
            let result = save.await;
            let _ = view.update(cx, |view, cx| {
                let result = result.map(|()| {
                    json!({"saved":true,"action":target,
                    "overrides":recorded_overrides(cx)})
                });
                reply.finish(view, result, cx);
            });
        })
        .detach();
        true
    }
}
