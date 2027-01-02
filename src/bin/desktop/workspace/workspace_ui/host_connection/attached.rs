//! Background connections in most-recently-active order.
use super::{ConnectionSession, HostConnection, HostId, HostIdentity, activity};
use crate::config::preferences::Preferences;
use gpui::{App, Window};
use rex_config::options::hosts::WARM_BACKGROUND_PANES;
use std::{collections::HashSet, path::Path};

const MAX_BACKGROUND_PANES: usize = 4;

#[derive(Default)]
pub(in super::super) struct AttachedHosts {
    background: Vec<HostConnection>,
    next_id: u64,
}

pub(in super::super) struct Selection {
    id: HostId,
    slot: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Disconnect {
    Keep,
    Remove,
    Activate(HostId),
    OpenLocal,
    CloseWindow,
}

impl AttachedHosts {
    pub(in super::super) fn allocate_id(&mut self) -> HostId {
        let id = HostId(self.next_id);
        self.next_id += 1;
        id
    }

    pub(super) fn attach(&mut self, host: HostConnection) {
        self.background.push(host);
    }

    pub(in super::super) fn iter(&self) -> impl Iterator<Item = &HostConnection> {
        self.background.iter()
    }

    pub(super) fn get_mut(&mut self, id: HostId) -> Option<&mut HostConnection> {
        self.background
            .iter_mut()
            .find(|host| host.identity.id == id)
    }

    pub(in super::super) fn sessions_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut ConnectionSession> {
        self.background.iter_mut().map(|host| &mut host.session)
    }

    pub(super) fn matching(
        &self,
        active: &HostIdentity,
        socket: &Path,
        canonical: Option<&str>,
        read_only: bool,
    ) -> Option<HostId> {
        std::iter::once(active)
            .chain(self.iter().map(|host| &host.identity))
            .find(|host| {
                host.read_only == read_only
                    && (host.socket == socket || canonical == Some(host.canonical_key.as_str()))
            })
            .map(|host| host.id)
    }

    pub(in super::super) fn selection(&self, id: HostId) -> Option<Selection> {
        let slot = self.iter().position(|host| host.identity.id == id)?;
        Some(Selection { id, slot })
    }

    pub(super) fn activate(
        &mut self,
        active: &mut HostConnection,
        selection: &Selection,
        window: &mut Window,
        cx: &mut App,
    ) {
        let next = &mut self.background[selection.slot];
        debug_assert_eq!(next.identity.id, selection.id);
        for (_, pane) in active.pane_registry.terminals.iter() {
            pane.update(cx, |pane, cx| {
                pane.set_workspace_focus(false, window, cx);
                pane.set_tab_visible(false, cx);
            });
        }
        active.activity.pause_clock();
        next.activity.follow_view(&active.activity);
        promote(active, &mut self.background, selection.slot);
        self.retain_warm_panes(cx);
        active.session.keys.reset();
        active.session.focused = None;
    }

    pub(in super::super) fn refresh_activity(&mut self, window: &Window, cx: &mut App) {
        for host in &mut self.background {
            activity::update_host_activity(host, None, window, cx);
        }
    }

    pub(in super::super) fn retain_warm_panes(&mut self, cx: &mut App) {
        let mut budget = WarmBudget::new(cx.global::<Preferences>());
        for host in &mut self.background {
            let session = &host.session;
            let view = session.state.as_ref().and_then(|state| state.view.as_ref());
            let active = session
                .focus
                .warm_tab(view)
                .and_then(|id| view?.windows.iter().find(|tab| tab.window_id == id));
            let terminals = &mut host.pane_registry.terminals;
            let keep =
                budget.reserve(terminals.warm_candidates(session.focused.as_deref(), active));
            terminals.retain_background(&keep, cx);
        }
    }

    pub(in super::super) fn can_disconnect(&self, host: &HostIdentity) -> bool {
        !self.background.is_empty() || !host.is_local()
    }

    pub(super) fn disconnect(
        &self,
        active: &HostIdentity,
        id: HostId,
        workspace: bool,
    ) -> Disconnect {
        if id != active.id {
            return Disconnect::Remove;
        }
        Disconnect::replacement(
            self.background.first().map(|host| host.identity.id),
            active.is_local(),
            workspace,
        )
    }

    pub(super) fn remove(&mut self, id: HostId) -> bool {
        let Some(selected) = self.selection(id) else {
            return false;
        };
        self.background.remove(selected.slot);
        true
    }
}

/// Each background host draws from the same window budget in activation order.
struct WarmBudget(usize);

impl WarmBudget {
    fn new(prefs: &Preferences) -> Self {
        Self(if prefs.flag(WARM_BACKGROUND_PANES) {
            MAX_BACKGROUND_PANES
        } else {
            0
        })
    }

    fn reserve<'a>(&mut self, mut order: impl Iterator<Item = &'a str>) -> HashSet<String> {
        let mut keep = HashSet::new();
        while self.0 > 0 {
            let Some(id) = order.next() else { break };
            if !keep.contains(id) {
                keep.insert(id.to_owned());
                self.0 -= 1;
            }
        }
        keep
    }
}

impl Disconnect {
    fn replacement(recent: Option<HostId>, local: bool, workspace: bool) -> Self {
        if let Some(host) = recent {
            Self::Activate(host)
        } else if local {
            Self::Keep
        } else if workspace {
            Self::OpenLocal
        } else {
            Self::CloseWindow
        }
    }
}

fn promote<T>(active: &mut T, background: &mut [T], slot: usize) {
    std::mem::swap(active, &mut background[slot]);
    background[..=slot].rotate_right(1);
}

#[cfg(test)]
mod tests {
    use super::{AttachedHosts, Disconnect, HostId, HostIdentity, WarmBudget, promote};
    use crate::config::preferences::Preferences;
    use rex_config::options::hosts::WARM_BACKGROUND_PANES;
    use std::{collections::HashSet, path::Path};

    #[test]
    fn allocated_ids_are_never_reused_for_late_updates() {
        let mut hosts = AttachedHosts::default();
        assert_eq!(hosts.allocate_id(), HostId(0));
        let failed = hosts.allocate_id();
        assert!(hosts.selection(failed).is_none());
        assert!(!hosts.remove(failed));
        assert_eq!(hosts.allocate_id(), HostId(2));
    }

    #[test]
    fn host_reuse_respects_access_mode_for_both_socket_and_endpoint() {
        let hosts = AttachedHosts::default();
        let active = HostIdentity {
            id: HostId(0),
            socket: "socket".into(),
            canonical_key: "user@host".into(),
            name: "Host".into(),
            read_only: true,
            lease: None,
        };
        for (socket, key) in [
            (active.socket.as_path(), None),
            (Path::new("relay"), Some(active.canonical_key.as_str())),
        ] {
            assert_eq!(hosts.matching(&active, socket, key, true), Some(active.id));
            assert_eq!(hosts.matching(&active, socket, key, false), None);
        }
        assert_eq!(
            hosts.matching(&active, Path::new("relay"), Some("other@host"), true),
            None
        );
    }

    #[test]
    fn activation_preserves_the_order_of_unselected_hosts() {
        let mut active = HostId(0);
        let mut others = [HostId(1), HostId(2), HostId(3), HostId(4)];
        promote(&mut active, &mut others, 2);
        assert_eq!(active, HostId(3));
        assert_eq!(others, [HostId(0), HostId(1), HostId(2), HostId(4)]);
        promote(&mut active, &mut others, 0);
        assert_eq!(active, HostId(0));
        assert_eq!(others, [HostId(3), HostId(1), HostId(2), HostId(4)]);
    }

    #[test]
    fn background_panes_use_one_budget_and_distinct_host_scopes() {
        let mut prefs = Preferences::default();
        prefs
            .client
            .options
            .insert(WARM_BACKGROUND_PANES.into(), true.into());
        let mut budget = WarmBudget::new(&prefs);
        let first = budget.reserve(["same-id", "same-id", "second"].into_iter());
        let second = budget.reserve(["same-id", "third", "fourth"].into_iter());
        assert_eq!(first, HashSet::from(["same-id".into(), "second".into()]));
        assert_eq!(second, HashSet::from(["same-id".into(), "third".into()]));
        assert!(budget.reserve(["fifth"].into_iter()).is_empty());
    }

    #[test]
    fn switching_then_disconnecting_restores_the_previous_active_host() {
        let mut active = HostId(0);
        let mut others = [HostId(1), HostId(2), HostId(3)];
        promote(&mut active, &mut others, 1);
        promote(&mut active, &mut others, 2);
        assert_eq!(active, HostId(3));
        assert_eq!(
            Disconnect::replacement(others.first().copied(), true, true),
            Disconnect::Activate(HostId(2))
        );
    }

    #[test]
    fn toggling_background_panes_recomputes_the_whole_window_budget() {
        let mut prefs = Preferences::default();
        for (enabled, expected) in [(true, 4), (false, 0), (true, 4)] {
            prefs
                .client
                .options
                .insert(WARM_BACKGROUND_PANES.into(), enabled.into());
            let mut budget = WarmBudget::new(&prefs);
            let keep = budget.reserve(["a", "b", "c", "d", "e"].into_iter());
            assert_eq!(keep.len(), expected);
            assert!(budget.reserve(["other-host"].into_iter()).is_empty());
        }
    }

    #[test]
    fn disconnect_prefers_the_last_active_host_then_the_local_server() {
        assert_eq!(
            Disconnect::replacement(Some(HostId(7)), false, true),
            Disconnect::Activate(HostId(7))
        );
        assert_eq!(Disconnect::replacement(None, true, true), Disconnect::Keep);
        assert_eq!(
            Disconnect::replacement(None, false, true),
            Disconnect::OpenLocal
        );
        assert_eq!(
            Disconnect::replacement(None, false, false),
            Disconnect::CloseWindow
        );
    }
}
