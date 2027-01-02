use super::{HostId, WorkspaceUi};
use crate::workspace::workspace_worker::PinnedTab;
use gpui::{App, WindowHandle};
use rex_api::workspace::SessionView;
use std::collections::{HashMap, HashSet};

pub(crate) enum WindowRole {
    Workspace,
    QuickTerminal(String),
    Detached(DetachedTabs),
}

pub(crate) struct DetachedTabs {
    pub(super) parent: WindowHandle<WorkspaceUi>,
    pub(super) origin: HostId,
    session: String,
    pub(super) tabs: HashSet<String>,
    pub(super) selected: Option<String>,
}

impl DetachedTabs {
    fn shows_tab(&self, session: &str, tab: &str) -> bool {
        self.session != session || self.tabs.contains(tab)
    }

    pub(super) fn register(&self, id: &str, child: WindowHandle<WorkspaceUi>, cx: &mut App) {
        let _ = self.parent.update(cx, |ui, window, cx| {
            if let Some(host) = ui.host_connection_mut(self.origin) {
                host.pane_registry.detached.insert(id.to_owned(), child);
            }
            if ui.connection.identity.id == self.origin {
                ui.reconcile(window, cx);
            }
            cx.notify();
        });
    }
}

impl WindowRole {
    pub(super) fn detached(
        parent: WindowHandle<WorkspaceUi>,
        origin: HostId,
        session: String,
        tab: &str,
    ) -> Self {
        Self::Detached(DetachedTabs {
            parent,
            origin,
            session,
            tabs: HashSet::from([tab.to_owned()]),
            selected: Some(tab.to_owned()),
        })
    }

    pub(crate) fn worker_pin(&self) -> Option<PinnedTab> {
        match self {
            Self::Workspace => None,
            Self::QuickTerminal(tab) => Some(PinnedTab::QuickTerminal(tab.clone())),
            Self::Detached(group) => group.selected.clone().map(PinnedTab::Detached),
        }
    }

    pub(in crate::workspace) fn is_workspace(&self) -> bool {
        matches!(self, Self::Workspace)
    }

    pub(super) fn selected_tab(&self) -> Option<&str> {
        match self {
            Self::Workspace => None,
            Self::QuickTerminal(tab) => Some(tab),
            Self::Detached(group) => group.selected.as_deref(),
        }
    }

    pub(super) fn accepts_notification(&self, tab: &str) -> bool {
        self.is_workspace() || self.selected_tab() == Some(tab)
    }

    pub(super) fn shows_tab(&self, session: &str, tab: &str) -> bool {
        match self {
            Self::Workspace => true,
            Self::QuickTerminal(id) => id == tab,
            Self::Detached(group) => group.shows_tab(session, tab),
        }
    }

    pub(super) fn reconcile_tab_selection(
        &mut self,
        view: Option<&SessionView>,
        children: &HashMap<String, WindowHandle<WorkspaceUi>>,
    ) -> bool {
        let group = match self {
            Self::Workspace => return true,
            Self::QuickTerminal(id) => {
                return view.is_some_and(|view| view.windows.iter().any(|t| t.window_id == *id));
            }
            Self::Detached(group) => group,
        };
        let Some(view) = view else { return true };
        let mut first = None;
        let mut active = None;
        for tab in &view.windows {
            let id = &tab.window_id;
            if !group.shows_tab(&view.session_id, id) || children.contains_key(id) {
                continue;
            }
            if group.selected.as_ref() == Some(id) {
                return true;
            }
            first.get_or_insert(id);
            if view.active_window_id.as_ref() == Some(id) {
                active = Some(id);
            }
        }
        group.selected = active.or(first).cloned();
        group.selected.is_some() || view.session_id != group.session
    }
}

#[cfg(test)]
mod tests {
    use super::{HostId, PinnedTab, WindowHandle, WindowRole};
    use rex_api::workspace::SessionView;
    use std::collections::HashMap;

    fn view(session: &str, tabs: &[&str]) -> serde_json::Result<SessionView> {
        serde_json::from_value(serde_json::json!({
            "session_id": session,
            "revision": 1,
            "active_window_id": tabs.first(),
            "windows": tabs.iter().map(|id| serde_json::json!({"window_id":id, "layers":[]})).collect::<Vec<_>>()
        }))
    }

    #[test]
    fn detached_selection_can_be_empty_without_becoming_a_workspace() -> serde_json::Result<()> {
        let parent = WindowHandle::new(1_u64.into());
        let mut child = WindowRole::detached(parent, HostId(7), "home".into(), "one");
        let children = HashMap::new();
        assert!(matches!(child.worker_pin(), Some(PinnedTab::Detached(id)) if id == "one"));
        assert!(!child.shows_tab("home", "two"));
        assert!(child.shows_tab("other", "two"));
        assert!(child.reconcile_tab_selection(Some(&view("other", &[])?), &children));
        assert!(!child.is_workspace());
        assert!(!child.accepts_notification("two"));
        assert_eq!(child.selected_tab(), None);
        assert!(child.reconcile_tab_selection(Some(&view("home", &["two", "one"])?), &children));
        assert_eq!(child.selected_tab(), Some("one"));
        assert!(!child.reconcile_tab_selection(Some(&view("home", &["two"])?), &children));
        Ok(())
    }

    #[test]
    fn only_the_regular_workspace_follows_unrelated_tabs() -> serde_json::Result<()> {
        let mut quick = WindowRole::QuickTerminal("one".into());
        assert!(matches!(quick.worker_pin(), Some(PinnedTab::QuickTerminal(id)) if id == "one"));
        assert!(!quick.shows_tab("home", "two"));
        let mut workspace = WindowRole::Workspace;
        assert!(workspace.worker_pin().is_none());
        assert!(workspace.shows_tab("home", "two"));
        let home = view("home", &["two"])?;
        let children = HashMap::new();
        assert!(!quick.reconcile_tab_selection(Some(&home), &children));
        assert!(workspace.reconcile_tab_selection(Some(&home), &children));
        Ok(())
    }
}
