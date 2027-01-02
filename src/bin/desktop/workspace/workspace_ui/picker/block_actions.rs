//! The keymap describes this client's keys. Only the focused block knows which
//! commands apply to its current selection and which toggles are on.
use super::{Picker, Sheet, WorkspaceUi};
use gpui::Context;
use rex_api::workspace::keymap::{ActionDecl, shortcut_args};
use rex_api::workspace::queries::{BlockAction, BlockShortcuts};
use serde_json::Value;
use std::collections::HashMap;

#[derive(PartialEq, Clone)]
struct Target {
    session: String,
    block: String,
    creator: String,
}

#[derive(Default)]
pub(super) struct BlockActions {
    target: Option<Target>,
    // Use the static keymap until we have a successful snapshot.
    actions: Option<HashMap<String, Vec<BlockAction>>>,
    _request: Option<gpui::Task<()>>,
}

impl BlockActions {
    fn set_actions(&mut self, creator: &str, shortcuts: BlockShortcuts) {
        let mut actions = HashMap::<_, Vec<_>>::new();
        for entry in shortcuts.actions {
            if let Some(name) = entry.name() {
                actions
                    .entry(format!("{creator}.{name}"))
                    .or_default()
                    .push(entry);
            }
        }
        self.actions = Some(actions);
    }

    fn state(&self, name: &str, args: &Value) -> Option<&BlockAction> {
        self.actions
            .as_ref()?
            .get(name)?
            .iter()
            .find(|entry| shortcut_args(&entry.args) == shortcut_args(args))
    }

    pub(super) fn includes(&self, action: &ActionDecl, args: &Value) -> bool {
        !matches!(action.kind.as_deref(), Some("block" | "method"))
            || self.actions.is_none()
            || self.state(&action.name, args).is_some()
    }

    pub(super) fn checked(&self, action: &str, args: &Value) -> bool {
        self.state(action, args).is_some_and(|entry| entry.checked)
    }

    pub(super) fn disabled_reason(&self, action: &str, args: &Value) -> Option<&str> {
        self.state(action, args)?.disabled_reason.as_deref()
    }
}

impl WorkspaceUi {
    fn palette_block_target(&self) -> Option<Target> {
        let state = self.connection.session.state.as_ref()?;
        if !state.server.supports_block_actions() {
            return None;
        }
        let block = self.active_id()?;
        let creator = self.block_creator(block)?;
        let method = format!("{creator}.shortcuts");
        if !self.extra_actions().any(|a| a.name == method) {
            return None;
        }
        Some(Target {
            session: state.view.as_ref()?.session_id.clone(),
            block: block.to_owned(),
            creator: creator.to_owned(),
        })
    }

    pub(super) fn sync_block_actions(&mut self, cx: &mut Context<Self>) {
        let target = self.palette_block_target();
        let Some(Picker {
            id,
            kind: Sheet::Commands(palette),
            ..
        }) = &mut self.picker
        else {
            return;
        };
        let host = self.connection.identity.id;
        if palette.host == host && target == palette.block_actions.target {
            return;
        }
        palette.host = host;
        palette.block_actions = BlockActions::default();
        let Some(target) = target else { return };
        let id = *id;
        let Some(commands) = self.connection.session.commands.clone() else {
            return;
        };
        palette.block_actions.target = Some(target.clone());
        palette.block_actions._request = Some(cx.spawn(async move |ui, cx| {
            let Ok(shortcuts) = commands
                .block_shortcuts(target.session.clone(), target.block.clone())
                .await
            else {
                return;
            };
            let _ = ui.update(cx, |ui, cx| {
                let Some(picker) = ui.picker.as_ref().filter(|p| p.id == id) else {
                    return;
                };
                let selected = ui.command_rows(cx).into_iter().nth(picker.chosen);
                let Some(Picker {
                    kind: Sheet::Commands(palette),
                    ..
                }) = &mut ui.picker
                else {
                    return;
                };
                if ui.connection.identity.id != host
                    || palette.block_actions.target.as_ref() != Some(&target)
                {
                    return;
                }
                palette
                    .block_actions
                    .set_actions(&target.creator, shortcuts);
                if let Some(old) = selected
                    && let Some((i, _)) = old.selection.resolve(ui.command_rows(cx))
                    && let Some(picker) = &mut ui.picker
                {
                    picker.chosen = i;
                }
                cx.notify();
            });
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::{ActionDecl, BlockActions};
    use serde_json::{Value, json};

    #[test]
    fn live_actions_hide_absent_commands_and_keep_toggle_and_disabled_state()
    -> serde_json::Result<()> {
        let mut actions = BlockActions::default();
        actions.set_actions(
            "demo",
            serde_json::from_value(json!({"actions":[
                {"action":"hidden","method":"toggle","checked":true,"disabled_reason":""},
                {"action":"hidden","args":{"value":false}},
                {"method":"rename","disabled_reason":"No selection"}
            ]}))?,
        );
        let [clear, other, hidden]: [ActionDecl; 3] = serde_json::from_value(json!([
            {"kind":"block","name":"demo.clear_filter"},
            {"kind":"lua","name":"other"},
            {"kind":"block","name":"demo.hidden"}
        ]))?;
        assert!(!actions.includes(&clear, &Value::Null));
        assert!(actions.includes(&other, &Value::Null));
        assert!(actions.includes(&hidden, &Value::Null));
        assert!(actions.checked("demo.hidden", &json!({})));
        assert!(!actions.checked("demo.toggle", &Value::Null));
        assert_eq!(actions.disabled_reason("demo.hidden", &Value::Null), None);
        assert_eq!(
            actions.disabled_reason("demo.rename", &Value::Null),
            Some("No selection")
        );
        Ok(())
    }

    #[test]
    fn custom_arguments_never_supply_state_for_the_base_action() -> serde_json::Result<()> {
        let action = serde_json::from_value(json!({"name":"demo.open", "kind":"block"}))?;
        let args = json!({"path":"a"});
        let mut actions = BlockActions::default();
        actions.set_actions(
            "demo",
            serde_json::from_value(json!({"actions":[
                {"action":"open","args":args,"checked":true,"disabled_reason":"Missing"},
                {"method":"empty","args":{},"checked":true}
            ]}))?,
        );
        assert!(!actions.includes(&action, &Value::Null));
        assert!(!actions.checked("demo.open", &json!({})));
        assert_eq!(actions.disabled_reason("demo.open", &Value::Null), None);
        assert!(actions.includes(&action, &args));
        assert!(actions.checked("demo.open", &args));
        assert_eq!(actions.disabled_reason("demo.open", &args), Some("Missing"));
        assert!(actions.checked("demo.empty", &Value::Null));
        Ok(())
    }

    #[test]
    fn empty_snapshot_differs_from_an_unsupported_or_failed_lookup() -> serde_json::Result<()> {
        let action = serde_json::from_value(json!({"name":"demo.go","kind":"block"}))?;
        let mut states = BlockActions::default();
        assert!(states.includes(&action, &Value::Null));
        for response in [json!({"actions":[]}), json!({"actions":null})] {
            states.set_actions("demo", serde_json::from_value(response)?);
            assert!(!states.includes(&action, &Value::Null));
        }
        Ok(())
    }
}
