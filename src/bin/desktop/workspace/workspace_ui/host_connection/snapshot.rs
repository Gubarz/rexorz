//! Compare a worker snapshot with the receiving host's state before installing it.
use super::super::{
    WindowRole,
    connection_session::{ConnectionSession, SnapshotChange},
};
use super::{HostConnection, PaneRegistry};
use crate::config::preferences::Preferences;
use gpui::App;
use rex_api::workspace::{
    LayoutAction, LayoutNode, WorkspaceAction, WorkspaceState, WorkspaceWindow,
};
use rex_config::options::appearance::{AUTOBALANCE, LAST_TAB};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Clone, Copy)]
pub(in super::super) enum SnapshotTarget {
    Foreground,
    Background,
}

impl HostConnection {
    pub(in super::super) fn apply_snapshot(
        &mut self,
        state: Arc<WorkspaceState>,
        target: SnapshotTarget,
        role: &WindowRole,
        cx: &mut App,
    ) -> SnapshotChange {
        let prefs = cx.global::<Preferences>();
        let writable = self
            .session
            .state
            .as_deref()
            .zip(self.session.commands.as_ref())
            .filter(|_| !self.identity.read_only);
        if let Some((previous, commands)) = writable
            && role.is_workspace()
            && prefs.text(LAST_TAB) == "close_session"
        {
            for id in newly_empty_sessions(previous, &state) {
                // The worker rechecks the empty pane set in case another tab arrived.
                let close = LayoutAction::CloseSession {
                    session: id.to_owned(),
                    confirmed: Some(HashSet::new()),
                };
                if let Err(error) = commands.send(WorkspaceAction::Layout(close)) {
                    self.session.notice = Some(error.to_string());
                }
            }
        }

        match target {
            SnapshotTarget::Foreground => {
                self.pane_registry.prune_manual_splits(&state);
                if let Some((previous, commands)) = writable
                    && prefs.flag(AUTOBALANCE)
                {
                    for action in autobalance(previous, &state, &self.pane_registry.manual_splits) {
                        let _ = commands.send(WorkspaceAction::Layout(action));
                    }
                }
                if !self.identity.read_only {
                    self.session
                        .preserve_parent_tab(role, &self.pane_registry.detached, &state);
                }
            }
            SnapshotTarget::Background => {
                self.pane_registry.terminals.background_snapshot(&state);
                self.port_forwards
                    .update(cx, |forwards, cx| forwards.reconcile_sources(&state, cx));
            }
        }

        let change = self.session.apply_snapshot(state);
        if change.session_changed {
            self.pane_registry.terminals.session_changed();
        }
        change
    }
}

impl ConnectionSession {
    // A detached child can take shared focus. A session switch clears this override.
    fn preserve_parent_tab<T>(
        &mut self,
        role: &WindowRole,
        detached: &HashMap<String, T>,
        next: &WorkspaceState,
    ) {
        let previous = next
            .view
            .as_ref()
            .and_then(|v| v.active_window_id.as_ref())
            .filter(|id| detached.contains_key(*id))
            .and_then(|_| self.selected_tab(role, detached))
            .map(|tab| tab.window_id.clone());
        self.focus.preserve_tab(previous);
    }
}

fn newly_empty_sessions<'a>(
    previous: &'a WorkspaceState,
    next: &'a WorkspaceState,
) -> impl Iterator<Item = &'a str> {
    next.sessions
        .iter()
        .map(|session| session.session_id.as_str())
        .filter(|id| {
            next.session_view(id)
                .is_some_and(|view| view.windows.is_empty())
                && previous
                    .session_view(id)
                    .is_some_and(|view| !view.windows.is_empty())
        })
}

fn collect_split_ids<'a>(layout: &'a LayoutNode, live: &mut HashSet<&'a str>) {
    if let Some(split) = &layout.split {
        live.insert(&split.split_id);
        collect_split_ids(&split.before, live);
        collect_split_ids(&split.after, live);
    }
}

impl PaneRegistry {
    fn prune_manual_splits(&mut self, state: &WorkspaceState) {
        if self.manual_splits.is_empty() {
            return;
        }
        let mut live = HashSet::new();
        for layout in state
            .sessions
            .iter()
            .filter_map(|session| state.session_view(&session.session_id))
            .flat_map(|view| &view.windows)
            .flat_map(|window| &window.layers)
            .filter_map(|layer| layer.layout.as_ref())
        {
            collect_split_ids(layout, &mut live);
        }
        self.manual_splits.retain(|id| live.contains(id.as_str()));
    }
}

fn tiled_count(tab: &WorkspaceWindow) -> usize {
    tab.layers
        .iter()
        .filter(|l| l.kind == "tiled")
        .map(|l| l.blocks.len())
        .sum()
}

fn autobalance<'a>(
    previous: &'a WorkspaceState,
    next: &'a WorkspaceState,
    preserved: &'a HashSet<String>,
) -> impl Iterator<Item = LayoutAction> + 'a {
    let views = previous
        .view
        .as_ref()
        .zip(next.view.as_ref())
        .filter(|(old, new)| old.session_id == new.session_id);
    views.into_iter().flat_map(move |(old, new)| {
        new.windows.iter().filter_map(move |tab| {
            let count = tiled_count(tab);
            if count <= 1 {
                return None;
            }
            let before = old.windows.iter().find(|t| t.window_id == tab.window_id)?;
            if tiled_count(before) == count {
                return None;
            }
            let mut old_ids = HashSet::new();
            for root in before
                .layers
                .iter()
                .filter_map(|layer| layer.layout.as_ref())
            {
                collect_split_ids(root, &mut old_ids);
            }
            Some(LayoutAction::AutoBalance {
                previous_splits: old_ids.into_iter().map(str::to_owned).collect(),
                window_id: tab.window_id.clone(),
                preserved: preserved.clone(),
            })
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{ConnectionSession, PaneRegistry, WindowRole, autobalance, newly_empty_sessions};
    use rex_api::workspace::{LayoutAction, SessionInfo, WorkspaceState};
    use serde_json::{Value, json};
    use std::{
        collections::{HashMap, HashSet},
        sync::Arc,
    };

    fn snapshot(id: &str, active: &str, tabs: Value) -> WorkspaceState {
        let mut state = WorkspaceState::default();
        state.sessions.push(SessionInfo {
            session_id: id.into(),
            label: String::new(),
        });
        state.view = Some(
            serde_json::from_value(json!({
                "session_id":id, "revision":1, "active_window_id":active, "windows":tabs
            }))
            .unwrap(),
        );
        state
    }

    #[test]
    fn close_requires_a_nonempty_to_empty_transition_on_this_host() {
        let occupied = snapshot("s", "tab", json!([{"window_id":"tab","layers":[]}]));
        let empty = snapshot("s", "", json!([]));
        assert!(newly_empty_sessions(&occupied, &empty).eq(["s"]));
        assert!(newly_empty_sessions(&empty, &empty).next().is_none());
        assert!(
            newly_empty_sessions(&WorkspaceState::default(), &empty)
                .next()
                .is_none()
        );
        assert!(
            newly_empty_sessions(&occupied, &WorkspaceState::default())
                .next()
                .is_none()
        );
    }

    #[test]
    fn a_child_taking_shared_focus_preserves_only_its_own_parent_tab() {
        let tabs = json!([
            {"window_id":"first","layers":[]},
            {"window_id":"second","layers":[]},
            {"window_id":"child","layers":[]}
        ]);
        let role = WindowRole::Workspace;
        let detached = HashMap::from([("child".into(), ())]);
        let mut parent = ConnectionSession::default();
        parent.apply_snapshot(Arc::new(snapshot("s", "second", tabs.clone())));
        let mut second_host = ConnectionSession::default();
        second_host.apply_snapshot(Arc::new(snapshot("s", "first", tabs.clone())));
        let child = Arc::new(snapshot("s", "child", tabs.clone()));
        second_host.preserve_parent_tab(&role, &detached, &child);
        second_host.apply_snapshot(Arc::clone(&child));
        parent.preserve_parent_tab(&role, &detached, &child);
        parent.apply_snapshot(child);
        assert_eq!(
            parent.selected_tab(&role, &detached).unwrap().window_id,
            "second"
        );

        assert_eq!(
            second_host
                .selected_tab(&role, &detached)
                .unwrap()
                .window_id,
            "first"
        );
        let other = Arc::new(snapshot("other", "child", tabs));
        parent.preserve_parent_tab(&role, &detached, &other);
        parent.apply_snapshot(other);
        assert_eq!(
            parent.selected_tab(&role, &detached).unwrap().window_id,
            "first"
        );
    }

    #[test]
    fn balance_uses_the_old_layout_and_only_live_manual_splits() {
        let leaf = |id: &str| json!({"rect":[0,0,1,1],"block_id":id});
        let split = |id: &str, after: Value| {
            json!({
                "rect":[0,0,1,1], "split":{
                    "split_id":id,"direction":"horizontal","ratio":0.5,
                    "before":leaf(id),"after":after
                }
            })
        };
        let layout = |session: &str, root: Value, ids: &[&str]| {
            snapshot(
                session,
                "t",
                json!([
                    {"window_id":"t", "layers":[{
                        "layer_id":"l", "kind":"tiled", "bounds":[0,0,1,1], "layout":root,
                        "blocks":ids.iter().map(|id|json!({"block_id":id})).collect::<Vec<_>>()
                    }]}
                ]),
            )
        };
        let previous = layout("s", split("old", leaf("b")), &["old", "b"]);
        let mut next = layout(
            "s",
            split("old", split("new", leaf("b"))),
            &["old", "new", "b"],
        );
        let mut panes = PaneRegistry {
            manual_splits: HashSet::from(["new".into(), "gone".into()]),
            ..PaneRegistry::default()
        };
        panes.prune_manual_splits(&next);
        let manual = &panes.manual_splits;
        let Some(LayoutAction::AutoBalance {
            previous_splits,
            preserved,
            window_id,
        }) = autobalance(&previous, &next, manual).next()
        else {
            panic!("adding a third tile should balance this tab")
        };
        assert_eq!(window_id, "t");
        assert_eq!(previous_splits, HashSet::from(["old".into()]));
        assert_eq!(preserved, HashSet::from(["new".into()]));
        assert!(autobalance(&next, &next, manual).next().is_none());
        next.view.as_mut().unwrap().session_id = "new session".into();
        assert!(autobalance(&previous, &next, manual).next().is_none());
    }
}
