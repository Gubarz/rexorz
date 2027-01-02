//! Tab shortcuts and their labels share the same host, session and window order.
use super::{HostId, cycle};
use rex_api::workspace::{SessionView, WorkspaceState};
use std::collections::{HashMap, HashSet};

type Tab<'a> = (HostId, &'a str, &'a str);
pub(super) type Hints<'a> = HashMap<Tab<'a>, &'a String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    Session,
    Sidebar,
}

impl Scope {
    pub(super) fn navigation(sidebar: bool, pinned: bool, current_only: bool) -> Self {
        if sidebar && !pinned && !current_only {
            Self::Sidebar
        } else {
            Self::Session
        }
    }

    // A single tab hides the strip according to its display scope, even when
    // keyboard navigation is limited to the current session.
    pub(super) fn hints<'a>(
        self,
        display: Self,
        hide_single: bool,
        labels: Option<&'a HashMap<i64, String>>,
        order: impl Fn(Self) -> TabOrder<'a>,
    ) -> Option<Hints<'a>> {
        let displayed = hide_single.then(|| order(display));
        if displayed
            .as_ref()
            .is_some_and(|order| order.tabs.len() == 1)
        {
            return None;
        }
        let mut hints = Hints::new();
        let Some(labels) = labels else {
            return Some(hints);
        };
        let tabs = displayed
            .filter(|_| display == self)
            .unwrap_or_else(|| order(self));
        for (&index, label) in labels {
            if let Some(tab) = tabs.goto(index) {
                if index == -1 {
                    hints.entry(tab).or_insert(label);
                } else {
                    hints.insert(tab, label);
                }
            }
        }
        Some(hints)
    }
}

pub(super) struct TabOrder<'a> {
    tabs: Vec<Tab<'a>>,
}

impl<'a> TabOrder<'a> {
    pub(super) fn session(
        host: HostId,
        view: Option<&'a SessionView>,
        visible: impl Fn(&str, &str) -> bool,
    ) -> Self {
        let mut tabs = Vec::new();
        if let Some(view) = view {
            for tab in &view.windows {
                if visible(&view.session_id, &tab.window_id) {
                    tabs.push((host, view.session_id.as_str(), tab.window_id.as_str()));
                }
            }
        }
        Self { tabs }
    }

    pub(super) fn expanded(
        hosts: impl Iterator<Item = (HostId, &'a WorkspaceState, &'a HashSet<String>)>,
    ) -> Self {
        let mut tabs = Vec::new();
        for (host, state, collapsed) in hosts {
            for session in &state.sessions {
                if !collapsed.contains(&session.session_id)
                    && let Some(view) = state.session_view(&session.session_id)
                {
                    for tab in &view.windows {
                        tabs.push((host, view.session_id.as_str(), tab.window_id.as_str()));
                    }
                }
            }
        }
        Self { tabs }
    }

    pub(super) fn goto(&self, index: i64) -> Option<Tab<'a>> {
        match index {
            -1 => self.tabs.last(),
            i if i > 0 => self.tabs.get(usize::try_from(i - 1).ok()?),
            _ => None,
        }
        .copied()
    }

    pub(super) fn adjacent(&self, host: HostId, tab: &str, previous: bool) -> Option<Tab<'a>> {
        let current = self
            .tabs
            .iter()
            .position(|&(h, _, id)| h == host && id == tab);
        match current {
            Some(index) => self.tabs.get(cycle(index, self.tabs.len(), previous)?),
            None if previous => self.tabs.last(),
            None => self.tabs.first(),
        }
        .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::{HostId, Scope, TabOrder, WorkspaceState};
    use rex_api::workspace::SessionInfo;
    use serde_json::json;
    use std::collections::{HashMap, HashSet};

    fn session() -> WorkspaceState {
        let mut state = WorkspaceState::default();
        state.sessions.push(SessionInfo {
            session_id: "s".into(),
            label: String::new(),
        });
        state.view = Some(
            serde_json::from_value(json!({
                "session_id": "s", "revision": 1,
                "windows": [{"window_id":"b", "layers":[]}, {"window_id":"a", "layers":[]}]
            }))
            .unwrap(),
        );
        state
    }

    #[test]
    fn navigation_follows_expanded_sessions_in_sidebar_order() {
        let state = session();
        let open = HashSet::new();
        let collapsed = HashSet::from(["s".to_owned()]);
        let tabs = TabOrder::expanded(
            [
                (HostId(2), &state, &open),
                (HostId(1), &state, &collapsed),
                (HostId(0), &state, &open),
            ]
            .into_iter(),
        );
        let first = Some((HostId(2), "s", "b"));
        let last = Some((HostId(0), "s", "a"));
        assert_eq!(tabs.goto(1), first);
        assert_eq!(tabs.goto(3), Some((HostId(0), "s", "b")));
        assert_eq!(tabs.goto(-1), last);
        assert_eq!(tabs.adjacent(HostId(0), "a", false), first);
        assert_eq!(tabs.adjacent(HostId(2), "b", true), last);
        assert_eq!(tabs.adjacent(HostId(1), "a", false), first);
        assert_eq!(tabs.adjacent(HostId(1), "a", true), last);
        for index in [0, -2, 5, i64::MAX] {
            assert_eq!(tabs.goto(index), None);
        }
    }

    #[test]
    fn sidebar_visibility_and_shortcut_scope_can_differ() {
        let state = session();
        let open = HashSet::new();
        let order = |scope| match scope {
            Scope::Session => TabOrder::session(HostId(0), state.view.as_ref(), |_, id| id == "a"),
            Scope::Sidebar => TabOrder::expanded(std::iter::once((HostId(0), &state, &open))),
        };
        let labels = HashMap::from([(1, "first".to_owned()), (-1, "last".to_owned())]);
        for scope in [
            Scope::navigation(false, false, false),
            Scope::navigation(true, true, false),
            Scope::navigation(true, false, true),
        ] {
            let hints = scope
                .hints(Scope::Sidebar, true, Some(&labels), order)
                .unwrap();
            assert_eq!(hints.len(), 1);
            assert_eq!(hints[&(HostId(0), "s", "a")], "first");
            assert!(
                scope
                    .hints(Scope::Session, true, Some(&labels), order)
                    .is_none()
            );
        }
    }

    #[test]
    fn sidebar_reuses_one_order_and_prefers_numbered_hints_to_last() {
        let first = (HostId(0), "s", "a");
        let last = (HostId(1), "s", "a");
        let calls = std::cell::Cell::new(0);
        let order = |scope| {
            assert_eq!(scope, Scope::Sidebar);
            calls.set(calls.get() + 1);
            TabOrder {
                tabs: vec![first, last],
            }
        };
        let scope = Scope::navigation(true, false, false);
        let aliases = HashMap::from([(1, "first".to_owned()), (-1, "last".to_owned())]);
        let numbered = HashMap::from([(2, "second".to_owned()), (-1, "last".to_owned())]);
        assert!(
            scope
                .hints(Scope::Sidebar, false, None, order)
                .unwrap()
                .is_empty()
        );
        assert_eq!(calls.get(), 0);
        let hints = scope
            .hints(Scope::Sidebar, true, Some(&aliases), order)
            .unwrap();
        assert_eq!(calls.get(), 1);
        assert_eq!(hints[&first], "first");
        assert_eq!(hints[&last], "last");
        let hints = scope
            .hints(Scope::Sidebar, true, Some(&numbered), order)
            .unwrap();
        assert_eq!(hints[&last], "second");
    }
}
