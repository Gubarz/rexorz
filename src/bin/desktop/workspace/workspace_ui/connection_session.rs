//! Session state shared by the active host and hosts running in the background.

use super::tab_groups;
use crate::{
    config::preferences::Preferences,
    workspace::{
        workspace_keys::WorkspaceKeymap,
        workspace_worker::{WorkspaceCommands, WorkspaceWorker},
    },
};
use gpui::Task;
use rex_api::workspace::{FocusTarget, WorkspaceAction, WorkspaceState, keymap::KeymapLayer};
use rex_config::preferences::KeybindPreset;
use serde_json::Value;
use std::sync::Arc;

#[derive(Default)]
pub(super) struct ConnectionSession {
    pub(super) tab_selection: tab_groups::Selection,
    pub(super) state: Option<Arc<WorkspaceState>>,
    pub(super) pending_focus: PendingFocus,
    pub(super) observer_tab: Option<String>,
    pub(super) observer_pane: Option<String>,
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

#[derive(Default)]
pub(super) struct PendingFocus {
    pub(super) tab: Option<String>,
    pub(super) pane: Option<String>,
    request: u64,
}

impl PendingFocus {
    pub(super) fn enqueue(
        &mut self,
        target: FocusTarget,
        send: impl FnOnce(FocusTarget, u64) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let request = self.request.wrapping_add(1);
        send(target.clone(), request)?;
        self.request = request;
        match target {
            FocusTarget::Tab(id) => {
                self.tab = Some(id);
                self.pane = None;
            }
            FocusTarget::Pane(id) => self.pane = Some(id),
        }
        Ok(())
    }

    fn clear(&mut self) {
        self.tab = None;
        self.pane = None;
    }

    pub(super) fn settle(&mut self, request: u64) -> bool {
        if request != self.request {
            return false;
        }
        self.clear();
        true
    }
}

pub(super) struct SnapshotChange {
    pub(super) session_changed: bool,
    pub(super) keymap_changed: bool,
}

impl ConnectionSession {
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
            self.observer_tab = None;
            self.observer_pane = None;
            self.pending_focus.clear();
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
        self.pending_focus.clear();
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
    use super::{ConnectionSession, FocusTarget, PendingFocus, WorkspaceState};
    use rex_api::workspace::{SessionView, keymap::ClientKeymap};
    use std::sync::Arc;

    fn snapshot(id: &str, revision: u64) -> Arc<WorkspaceState> {
        let mut state = WorkspaceState::default();
        state.view = Some(SessionView {
            session_id: id.into(),
            revision,
            label: String::new(),
            active_window_id: None,
            windows: Vec::new(),
        });
        state.keymap = Some(Arc::new(ClientKeymap::default()));
        Arc::new(state)
    }

    #[test]
    fn session_switch_clears_local_focus_but_a_new_revision_keeps_it() {
        let mut session = ConnectionSession::default();
        assert!(session.apply_snapshot(snapshot("one", 1)).keymap_changed);
        session.observer_tab = Some("tab".into());
        session.observer_pane = Some("pane".into());
        session.pending_focus.tab = Some("next".into());

        let change = session.apply_snapshot(snapshot("one", 2));
        assert!(!change.session_changed);
        assert!(!change.keymap_changed);
        assert_eq!(session.observer_tab.as_deref(), Some("tab"));
        assert_eq!(session.observer_pane.as_deref(), Some("pane"));
        assert_eq!(session.pending_focus.tab.as_deref(), Some("next"));

        let change = session.apply_snapshot(snapshot("two", 2));
        assert!(change.session_changed);
        assert!(session.observer_tab.is_none());
        assert!(session.observer_pane.is_none());
        assert!(session.pending_focus.tab.is_none());
    }

    #[test]
    fn only_the_latest_successful_focus_request_can_clear_the_pending_target() -> anyhow::Result<()>
    {
        let mut pending = PendingFocus::default();
        pending.enqueue(FocusTarget::Tab("t".into()), |_, id| {
            assert_eq!(id, 1);
            Ok(())
        })?;
        pending.enqueue(FocusTarget::Pane("p".into()), |_, id| {
            assert_eq!(id, 2);
            Ok(())
        })?;
        assert!(!pending.settle(1));
        let failed = pending.enqueue(FocusTarget::Tab("other".into()), |_, _| {
            anyhow::bail!("connection closed")
        });
        assert!(failed.is_err());
        assert_eq!(pending.tab.as_deref(), Some("t"));
        assert_eq!(pending.pane.as_deref(), Some("p"));
        assert!(pending.settle(2));
        assert!(pending.tab.is_none());
        assert!(pending.pane.is_none());
        Ok(())
    }

    #[test]
    fn disconnect_discards_pending_focus_without_reusing_its_receipt() -> anyhow::Result<()> {
        let mut session = ConnectionSession::default();
        session.apply_snapshot(snapshot("first", 1));
        session
            .pending_focus
            .enqueue(FocusTarget::Tab("old".into()), |_, _| Ok(()))?;
        session.disconnected("lost connection".into());
        assert!(session.state.is_none());
        assert!(session.pending_focus.tab.is_none());
        assert_eq!(session.notice.as_deref(), Some("lost connection"));
        session
            .pending_focus
            .enqueue(FocusTarget::Tab("new".into()), |_, _| Ok(()))?;
        assert!(!session.pending_focus.settle(1));
        assert_eq!(session.pending_focus.tab.as_deref(), Some("new"));
        Ok(())
    }
}
