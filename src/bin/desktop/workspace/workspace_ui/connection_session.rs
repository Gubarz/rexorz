//! Session state shared by the active host and hosts running in the background.

use super::{WindowRole, tab_groups};
use crate::{
    config::preferences::Preferences,
    workspace::{
        selection::{Focus, Scope},
        workspace_keys::WorkspaceKeymap,
        workspace_worker::{WorkspaceCommands, WorkspaceWorker},
    },
};
use gpui::Task;
use rex_api::workspace::{WorkspaceAction, WorkspaceState, WorkspaceWindow, keymap::KeymapLayer};
use rex_config::preferences::KeybindPreset;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct ConnectionSession {
    pub(super) tab_selection: tab_groups::Selection,
    pub(super) state: Option<Arc<WorkspaceState>>,
    pub(super) focus: Focus,
    pub(super) focused: Option<String>,
    pub(super) worker: Option<WorkspaceWorker>,
    pub(super) commands: Option<WorkspaceCommands>,
    pub(super) notice: Option<String>,
    pub(super) keys: WorkspaceKeymap,
    pub(super) select_on_connect: Option<String>,
    pending_defaults: Option<KeybindPreset>,
    pending_shortcuts: Option<Vec<KeymapLayer>>,
    pub(super) update_task: Option<Task<()>>,
}

pub(super) struct SnapshotChange {
    pub(super) session_changed: bool,
    pub(super) keymap_changed: bool,
}

impl ConnectionSession {
    pub(super) fn selected_tab<T>(
        &self,
        role: &WindowRole,
        detached: &HashMap<String, T>,
    ) -> Option<&WorkspaceWindow> {
        let view = self.state.as_ref()?.view.as_ref()?;
        let scope = if role.is_workspace() {
            Scope::Workspace
        } else {
            Scope::Pinned(role.selected_tab())
        };
        self.focus.tab(view, scope, detached)
    }

    pub(super) fn complete_connection(
        &mut self,
        commands: WorkspaceCommands,
        state: Arc<WorkspaceState>,
        prefs: &Preferences,
    ) -> bool {
        let label = prefs.text(rex_config::options::general::CLIENT_LABEL);
        if !label.is_empty() {
            commands.set_client_label(label);
        }
        commands.set_undo_close_seconds(prefs.undo_close_seconds());
        if let Some(session) = self.select_on_connect.take() {
            let _ = commands.send(WorkspaceAction::SelectSession(session));
        }
        self.commands = Some(commands);
        if let Some(preset) = self.pending_defaults.take() {
            self.apply_defaults(preset);
        }
        if let Some(overrides) = self.pending_shortcuts.take() {
            self.apply_shortcuts(overrides);
        }
        self.notice = None;
        self.install_state(state)
    }

    fn install_state(&mut self, state: Arc<WorkspaceState>) -> bool {
        let keymap_changed = self.keys.update(&state.keymap);
        self.state = Some(state);
        keymap_changed
    }

    pub(super) fn apply_snapshot(&mut self, state: Arc<WorkspaceState>) -> SnapshotChange {
        let previous = self.state.as_ref().and_then(|s| s.view.as_ref());
        let session_changed =
            previous.map(|v| &v.session_id) != state.view.as_ref().map(|v| &v.session_id);
        if session_changed {
            self.focus.session_changed();
            self.tab_selection.clear();
        }
        self.tab_selection.prune(&state);
        SnapshotChange {
            session_changed,
            keymap_changed: self.install_state(state),
        }
    }

    pub(super) fn disconnected(&mut self, message: String) {
        self.commands = None;
        self.state = None;
        self.tab_selection.clear();
        self.focus.clear_pending();
        self.notice = Some(message);
    }

    pub(super) fn config_reload_finished(&mut self, call_id: String, outcome: Result<(), String>) {
        if let Some(commands) = &self.commands {
            let reply = outcome
                .as_ref()
                .map(|()| Value::Null)
                .map_err(|error| ("bad_config", error.as_str()));
            let _ = commands.reply_perform(call_id, reply);
        }
        self.notice = outcome.err();
    }

    pub(super) fn apply_defaults(&mut self, preset: KeybindPreset) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(WorkspaceAction::Layout(
                rex_api::workspace::LayoutAction::ApplyKeymapDefaults(
                    crate::workspace::workspace_keys::keymap_defaults(preset),
                ),
            ));
        } else {
            self.pending_defaults = Some(preset);
        }
    }

    pub(super) fn apply_shortcuts(&mut self, overrides: Vec<KeymapLayer>) {
        if let Some(commands) = &self.commands {
            let _ = commands.send(WorkspaceAction::Layout(
                rex_api::workspace::LayoutAction::ApplyShortcuts(overrides),
            ));
        } else {
            self.pending_shortcuts = Some(overrides);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ConnectionSession, WindowRole, WorkspaceState};
    use rex_api::workspace::{FocusTarget, SessionView, keymap::ClientKeymap};
    use std::{collections::HashMap, sync::Arc};

    fn snapshot(id: &str, revision: u64) -> Arc<WorkspaceState> {
        let mut state = WorkspaceState::default();
        state.view = Some(SessionView {
            session_id: id.into(),
            revision,
            label: String::new(),
            active_window_id: Some("server".into()),
            windows: ["server", "observer", "next"]
                .map(|id| {
                    serde_json::from_value(serde_json::json!({"window_id":id,"layers":[]})).unwrap()
                })
                .into(),
        });
        state.keymap = Some(Arc::new(ClientKeymap::default()));
        Arc::new(state)
    }

    fn tab(session: &ConnectionSession) -> Option<&str> {
        session
            .selected_tab(&WindowRole::Workspace, &HashMap::<String, ()>::new())
            .map(|t| t.window_id.as_str())
    }

    #[test]
    fn session_switch_clears_local_focus_but_a_new_revision_keeps_it() -> anyhow::Result<()> {
        let mut session = ConnectionSession::default();
        assert!(session.apply_snapshot(snapshot("one", 1)).keymap_changed);
        session.focus.observe(FocusTarget::Tab("observer".into()));
        session
            .focus
            .enqueue(FocusTarget::Tab("next".into()), |_, _| Ok(()))?;

        let change = session.apply_snapshot(snapshot("one", 2));
        assert!(!change.session_changed);
        assert!(!change.keymap_changed);
        assert_eq!(session.focus.warm_tab(None), Some("observer"));
        assert_eq!(tab(&session), Some("next"));

        let change = session.apply_snapshot(snapshot("two", 2));
        assert!(change.session_changed);
        assert_eq!(session.focus.warm_tab(None), None);
        assert_eq!(tab(&session), Some("server"));
        Ok(())
    }

    #[test]
    fn disconnect_discards_pending_focus_without_reusing_its_receipt() -> anyhow::Result<()> {
        let mut session = ConnectionSession::default();
        session.apply_snapshot(snapshot("first", 1));
        session
            .focus
            .enqueue(FocusTarget::Tab("next".into()), |_, _| Ok(()))?;
        session.disconnected("lost connection".into());
        assert!(session.state.is_none());
        assert_eq!(session.notice.as_deref(), Some("lost connection"));
        session.state = Some(snapshot("first", 2));
        assert_eq!(tab(&session), Some("server"));
        session
            .focus
            .enqueue(FocusTarget::Tab("next".into()), |_, _| Ok(()))?;
        assert!(!session.focus.settle(1));
        assert_eq!(tab(&session), Some("next"));
        Ok(())
    }
}
