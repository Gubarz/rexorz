use super::{picker::Choice, *};
use rex_api::workspace::{ScratchpadKind, ScratchpadRequest, valid_scratchpad_name};

impl WorkspaceUi {
    pub(super) fn scratchpad_rows(&self, query: &str) -> Vec<Choice> {
        let Some(view) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|state| state.view.as_ref())
        else {
            return Vec::new();
        };
        let query = query.trim();
        let mut exists = false;
        let mut rows: Vec<_> = view
            .scratchpads()
            .map(|scratchpad| {
                exists |= scratchpad.name == query;
                let verb = if scratchpad.is_active(view) {
                    "Hide"
                } else {
                    "Show"
                };
                Choice {
                    title: format!("{verb} {}", scratchpad.name),
                    action: "client.scratchpad.toggle".into(),
                    args: json!({"name": scratchpad.name}),
                }
            })
            .collect();
        rows.sort_by(|a, b| a.args["name"].as_str().cmp(&b.args["name"].as_str()));
        if !exists && valid_scratchpad_name(query) {
            rows.push(Choice {
                title: format!("Create {query}"),
                action: "client.scratchpad.toggle".into(),
                args: json!({"name": query, "create_only": true}),
            });
        }
        rows
    }

    pub(super) fn toggle_quick_terminal(
        &mut self,
        caller: &mut Caller<'_>,
        cx: &mut Context<Self>,
    ) {
        let (Some(view), Some(tab)) = (
            self.connection
                .session
                .state
                .as_ref()
                .and_then(|state| state.view.as_ref()),
            self.tab(),
        ) else {
            return;
        };
        self.send_with_hosts(
            WorkspaceAction::ToggleScratchpad(ScratchpadRequest {
                session: view.session_id.clone(),
                window: tab.window_id.clone(),
                kind: ScratchpadKind::QuickTerminal,
            }),
            Vec::new(),
            caller.take_receipt(),
            cx,
        );
    }

    pub(super) fn scratchpad_action(
        &mut self,
        args: &Value,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = args["name"].as_str() else {
            if self.can_open_action_sheet(caller) {
                self.open_sheet(Sheet::Scratchpads, String::new(), window, cx);
            }
            return;
        };
        let (Some(view), Some(tab)) = (
            self.connection
                .session
                .state
                .as_ref()
                .and_then(|state| state.view.as_ref()),
            self.tab(),
        ) else {
            return;
        };
        let show_in = view
            .scratchpads()
            .find(|scratchpad| scratchpad.name == name.trim() && !scratchpad.is_active(view))
            .and_then(|scratchpad| {
                self.connection
                    .pane_registry
                    .detached
                    .get(&scratchpad.window.window_id)
                    .copied()
            });
        let action = WorkspaceAction::ToggleScratchpad(ScratchpadRequest {
            session: view.session_id.clone(),
            window: tab.window_id.clone(),
            kind: ScratchpadKind::Named {
                name: name.into(),
                create_only: args["create_only"] == true,
            },
        });
        self.send_with_hosts(action, Vec::new(), caller.take_receipt(), cx);
        if let Some(handle) = show_in {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    cx.activate(true);
                });
            });
        }
    }
}
