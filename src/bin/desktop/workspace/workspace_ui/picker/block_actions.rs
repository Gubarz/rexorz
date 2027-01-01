//! The keymap describes this client's keys. Only the focused block knows which
//! commands apply to its current selection and which toggles are on.
use super::*;
use crate::workspace::workspace_keys::shortcut_args;
use rex_api::workspace::client::WorkspaceQuery;

type States = HashMap<String, Vec<Value>>;

#[derive(PartialEq, Clone)]
struct Target {
    host: HostId,
    session: String,
    block: String,
    creator: String,
}

#[derive(Default)]
pub(super) struct BlockActions {
    target: Option<Target>,
    // Use the static keymap until we have a successful snapshot.
    actions: Option<States>,
    _request: Option<gpui::Task<()>>,
}

impl BlockActions {
    fn parse(creator: &str, response: &Value) -> Option<States> {
        let mut states = States::new();
        let entries = response.get("actions")?;
        if !entries.is_null() {
            for entry in entries.as_array()? {
                let Some(name) = entry["action"]
                    .as_str()
                    .or_else(|| entry["method"].as_str())
                    .filter(|name| !name.is_empty() && !name.contains('.'))
                else {
                    continue;
                };
                let name = format!("{creator}.{name}");
                states.entry(name).or_default().push(entry.clone());
            }
        }
        Some(states)
    }

    fn state(&self, name: &str, args: &Value) -> Option<&Value> {
        self.actions
            .as_ref()?
            .get(name)?
            .iter()
            .find(|entry| shortcut_args(&entry["args"]) == shortcut_args(args))
    }

    pub(super) fn includes(&self, action: &Value, args: &Value) -> bool {
        !matches!(action["kind"].as_str(), Some("block" | "method"))
            || self.actions.is_none()
            || action["name"]
                .as_str()
                .is_some_and(|name| self.state(name, args).is_some())
    }

    pub(super) fn checked(&self, action: &str, args: &Value) -> bool {
        self.state(action, args)
            .is_some_and(|entry| entry["checked"] == true)
    }

    pub(super) fn disabled_reason(&self, action: &str, args: &Value) -> Option<&str> {
        self.state(action, args)?["disabled_reason"]
            .as_str()
            .filter(|s| !s.is_empty())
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
        if !self.extra_actions().any(|a| a["name"] == method) {
            return None;
        }
        Some(Target {
            host: self.connection.identity.id,
            session: state.view.as_ref()?.session_id.clone(),
            block: block.to_owned(),
            creator: creator.to_owned(),
        })
    }

    pub(super) fn sync_block_actions(&mut self, cx: &mut Context<Self>) {
        let target = self.palette_block_target();
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        if target == picker.block_actions.target {
            return;
        }
        picker.block_actions = BlockActions::default();
        let Some(target) = target else { return };
        let id = picker.id;
        let Some(commands) = self.connection.session.commands.clone() else {
            return;
        };
        let query = WorkspaceQuery::Shortcuts {
            session: target.session.clone(),
            block: target.block.clone(),
        };
        picker.block_actions.target = Some(target.clone());
        picker.block_actions._request = Some(cx.spawn(async move |ui, cx| {
            let Ok(reply) = commands.query(query).await else {
                return;
            };
            let Some(actions) = BlockActions::parse(&target.creator, &reply) else {
                return;
            };
            let _ = ui.update(cx, |ui, cx| {
                let Some(picker) = ui
                    .picker
                    .as_ref()
                    .filter(|p| p.id == id && p.block_actions.target.as_ref() == Some(&target))
                else {
                    return;
                };
                let selected = ui.choices(cx).get(picker.chosen).cloned();
                let Some(picker) = &mut ui.picker else { return };
                picker.block_actions.actions = Some(actions);
                if let Some(old) = selected
                    && let Some(i) = ui
                        .choices(cx)
                        .iter()
                        .position(|row| row.action == old.action && row.args == old.args)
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
    use super::*;

    #[test]
    fn live_actions_hide_absent_commands_and_keep_toggle_and_disabled_state() {
        let actions = BlockActions {
            actions: BlockActions::parse(
                "demo",
                &json!({"actions":[
                    {"action":"hidden","method":"toggle","checked":true},
                    {"action":"hidden","args":{"value":false}},
                    {"method":"rename","disabled_reason":"No selection"}
                ]}),
            ),
            ..Default::default()
        };
        assert!(!actions.includes(
            &json!({"kind":"block","name":"demo.clear_filter"}),
            &Value::Null
        ));
        assert!(actions.includes(&json!({"kind":"lua","name":"other"}), &Value::Null));
        assert!(actions.includes(&json!({"kind":"block","name":"demo.hidden"}), &Value::Null));
        assert!(actions.checked("demo.hidden", &json!({})));
        assert!(!actions.checked("demo.toggle", &Value::Null));
        assert_eq!(
            actions.disabled_reason("demo.rename", &Value::Null),
            Some("No selection")
        );
    }

    #[test]
    fn custom_arguments_never_supply_state_for_the_base_action() {
        let action = json!({"name":"demo.open", "kind":"block"});
        let args = json!({"path":"a"});
        let actions = BlockActions {
            actions: BlockActions::parse(
                "demo",
                &json!({"actions":[
                    {"action":"open","args":args,"checked":true,"disabled_reason":"Missing"},
                    {"method":"empty","args":{},"checked":true}
                ]}),
            ),
            ..Default::default()
        };
        assert!(!actions.includes(&action, &Value::Null));
        assert!(!actions.checked("demo.open", &json!({})));
        assert_eq!(actions.disabled_reason("demo.open", &Value::Null), None);
        assert!(actions.includes(&action, &args));
        assert!(actions.checked("demo.open", &args));
        assert_eq!(actions.disabled_reason("demo.open", &args), Some("Missing"));
        assert!(actions.checked("demo.empty", &Value::Null));
    }

    #[test]
    fn empty_snapshot_differs_from_an_unsupported_or_failed_lookup() {
        let action = json!({"name":"demo.go","kind":"block"});
        assert!(BlockActions::default().includes(&action, &Value::Null));
        for response in [json!({"actions":[]}), json!({"actions":null})] {
            let states = BlockActions {
                actions: BlockActions::parse("demo", &response),
                ..Default::default()
            };
            assert!(!states.includes(&action, &Value::Null));
        }
    }
}
