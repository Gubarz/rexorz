use super::*;
use anyhow::Context as _;
use rex_api::workspace::{LayoutAction, SessionView, TabOperation};

#[derive(Default)]
pub(super) struct Selection {
    session: String,
    anchor: String,
    windows: HashSet<String>,
}

impl Selection {
    pub(super) fn is_session(&self, session: &str) -> bool {
        self.session == session
    }

    pub(super) fn includes(&self, session: &str, tab: &str) -> bool {
        self.session == session && self.windows.contains(tab)
    }

    pub(super) fn clear(&mut self) -> bool {
        if self.windows.is_empty() {
            return false;
        }
        *self = Self::default();
        true
    }

    pub(super) fn prune(&mut self, state: &rex_api::workspace::WorkspaceState) {
        self.retain_windows(state.session_view(&self.session));
    }

    fn retain_windows(&mut self, view: Option<&SessionView>) {
        self.windows.retain(|id| {
            view.is_some_and(|view| view.windows.iter().any(|window| &window.window_id == id))
        });
        if self.windows.len() < 2 {
            *self = Self::default();
        } else if !self.windows.contains(&self.anchor)
            && let Some(anchor) = view
                .into_iter()
                .flat_map(|view| &view.windows)
                .find(|window| self.windows.contains(&window.window_id))
        {
            self.anchor.clone_from(&anchor.window_id);
        }
    }

    fn range(view: &SessionView, anchor: &str, tab: &str) -> HashSet<String> {
        let position = |id: &str| {
            view.windows
                .iter()
                .position(|window| window.window_id == id)
        };
        let Some(end) = position(tab) else {
            return HashSet::new();
        };
        let start = position(anchor).unwrap_or(end);
        view.windows[start.min(end)..=start.max(end)]
            .iter()
            .map(|window| window.window_id.clone())
            .collect()
    }
}

impl WorkspaceUi {
    pub(super) fn select_tab_range(
        &mut self,
        session: &str,
        tab: &str,
        shift: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !shift || self.connection.identity.read_only || !self.role.is_workspace() {
            if self.connection.session.tab_selection.clear() {
                cx.notify();
            }
            return false;
        }
        let Some(view) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|state| state.session_view(session))
        else {
            return false;
        };
        let anchor = if self.connection.session.tab_selection.session == session
            && !self.connection.session.tab_selection.anchor.is_empty()
        {
            self.connection.session.tab_selection.anchor.as_str()
        } else {
            view.active_window_id.as_deref().unwrap_or(tab)
        };
        let windows = Selection::range(view, anchor, tab);
        if windows.len() < 2 {
            if self.connection.session.tab_selection.clear() {
                cx.notify();
            }
            return false;
        }
        self.connection.session.tab_selection = Selection {
            session: session.to_owned(),
            anchor: anchor.to_owned(),
            windows,
        };
        cx.notify();
        true
    }

    pub(super) fn tab_group(&self, session: &str, tab: &str) -> Vec<String> {
        if self.connection.session.tab_selection.includes(session, tab)
            && let Some(view) = self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|state| state.session_view(session))
        {
            return view
                .windows
                .iter()
                .filter(|window| {
                    self.connection
                        .session
                        .tab_selection
                        .windows
                        .contains(&window.window_id)
                })
                .map(|window| window.window_id.clone())
                .collect();
        }
        vec![tab.to_owned()]
    }

    pub(super) fn selected_tab_group(&self) -> Option<(&str, Vec<String>)> {
        let selection = &self.connection.session.tab_selection;
        let view = self.connection.session.state.as_ref()?.view.as_ref()?;
        if !selection.is_session(&view.session_id) {
            return None;
        }
        let windows: Vec<_> = view
            .windows
            .iter()
            .filter(|window| selection.windows.contains(&window.window_id))
            .map(|window| window.window_id.clone())
            .collect();
        (windows.len() > 1).then_some((&selection.session, windows))
    }

    pub(super) fn send_tabs(
        &mut self,
        session: String,
        windows: Vec<String>,
        operation: TabOperation,
        receipt: Option<PerformReceipt>,
        cx: &mut Context<Self>,
    ) {
        self.send_with_hosts(
            WorkspaceAction::Layout(LayoutAction::Tabs {
                session,
                windows,
                operation,
            }),
            Vec::new(),
            receipt,
            cx,
        );
    }

    pub(super) fn mute_tabs(
        &mut self,
        ids: Vec<String>,
        reply: Option<PerformReply>,
        cx: &mut Context<Self>,
    ) {
        let muted = !ids
            .iter()
            .all(|id| cx.global::<Preferences>().activity.muted_tabs.contains(id));
        let receipt = cx.global::<Preferences>().set_persisted(Change::TabMute {
            ids: ids.clone(),
            muted,
        });
        let receipt = match receipt {
            Ok(receipt) => receipt,
            Err(error) => {
                let message = PerformReply::complete(reply, "failed", Err(error));
                self.connection_notice(message, cx);
                return;
            }
        };
        let origin = self.connection.identity.id;
        cx.spawn(async move |view, cx| {
            let result = receipt
                .await
                .context("preference writer stopped")
                .and_then(|result| result.map(|()| Value::Null));
            let message = PerformReply::complete(reply, "failed", result);
            let _ = view.update(cx, |ui, cx| {
                let Some(host) = ui.host_connection_mut(origin) else {
                    return;
                };
                if let Some(message) = message {
                    host.session.notice = Some(message);
                } else if muted {
                    for id in ids {
                        host.activity.clear_unread(&id);
                    }
                } else {
                    return;
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn tab_group_position(
        &self,
        session: &str,
        windows: &[String],
        forward: bool,
    ) -> Option<Option<String>> {
        let view = self
            .connection
            .session
            .state
            .as_ref()?
            .session_view(session)?;
        let mut positions = view
            .windows
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| windows.contains(&tab.window_id).then_some(index));
        let first = positions.next()?;
        let last = positions.next_back().unwrap_or(first);
        let before = if forward {
            view.windows.get(last + 1)?;
            view.windows.get(last + 2)
        } else {
            Some(view.windows.get(first.checked_sub(1)?)?)
        };
        Some(before.map(|tab| tab.window_id.clone()))
    }

    pub(super) fn tab_merge_target(
        &self,
        session: &str,
        windows: &[String],
    ) -> Option<(&str, &str)> {
        let view = self.connection.session.state.as_ref()?.view.as_ref()?;
        let current = self.tab()?;
        if self.connection.identity.read_only
            || self.connection.session.commands.is_none()
            || !self.role.is_workspace()
            || view.session_id != session
            || windows.contains(&current.window_id)
            || windows
                .iter()
                .any(|id| self.connection.pane_registry.detached.contains_key(id))
        {
            return None;
        }
        let tiled = current.layers.iter().find(|layer| layer.kind == "tiled")?;
        let target = self
            .active_id()
            .filter(|id| tiled.blocks.iter().any(|block| block.block_id == *id))
            .or_else(|| tiled.blocks.first().map(|block| block.block_id.as_str()))?;
        Some((&current.window_id, target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(tabs: &[&str]) -> SessionView {
        SessionView {
            session_id: "session".into(),
            revision: 0,
            label: String::new(),
            active_window_id: tabs.first().map(|id| id.to_string()),
            windows: tabs
                .iter()
                .map(|id| WorkspaceWindow {
                    window_id: id.to_string(),
                    label: String::new(),
                    focused_block_id: None,
                    zoomed_block_id: None,
                    tiled_zoomed_block_id: None,
                    layers: Vec::new(),
                })
                .collect(),
        }
    }

    #[test]
    fn selection_prunes_closed_tabs_and_clears_without_a_live_group() {
        let selected = || Selection {
            session: "session".into(),
            anchor: "a".into(),
            windows: ["a".into(), "b".into(), "c".into()].into(),
        };
        let mut selection = selected();
        selection.retain_windows(Some(&session(&["b", "c", "d"])));
        assert_eq!(selection.anchor, "b");
        assert!(!selection.includes("session", "a"));
        assert!(!selection.includes("other-session", "b"));
        assert!(selection.includes("session", "b"));
        selection.retain_windows(Some(&session(&["c", "d"])));
        assert!(!selection.is_session("session"));
        assert!(selection.windows.is_empty());
        let mut selection = selected();
        selection.retain_windows(None);
        assert!(selection.windows.is_empty());
    }
}
