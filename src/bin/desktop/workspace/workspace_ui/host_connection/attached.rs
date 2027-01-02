//! Background connections in most-recently-active order.
use super::{ConnectionSession, HostConnection, HostId, HostIdentity};
use std::path::Path;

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

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = &mut HostConnection> {
        self.background.iter_mut()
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

    pub(super) fn activate(&mut self, active: &mut HostConnection, selection: &Selection) {
        let next = &mut self.background[selection.slot];
        debug_assert_eq!(next.identity.id, selection.id);
        next.activity.follow_view(&active.activity);
        promote(active, &mut self.background, selection.slot);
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
    use super::{AttachedHosts, Disconnect, HostId, HostIdentity, promote};
    use std::path::Path;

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
