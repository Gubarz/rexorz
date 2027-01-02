use super::{BlockEvent, DesktopNotification, WorkspaceState, WorkspaceUpdate};
use std::sync::Arc;

/// Snapshot and receipts owed to the UI after reconciliation on this connection.
pub(super) struct Publication {
    last: Arc<WorkspaceState>,
    pub(super) geometry: Vec<u64>,
    pub(super) focus: Option<u64>,
    pub(super) navigation: Option<(u64, bool)>,
    pub(super) tab: Option<WorkspaceUpdate>,
}

impl Publication {
    pub(super) fn new(last: Arc<WorkspaceState>) -> Self {
        Self {
            last,
            geometry: Vec::new(),
            focus: None,
            navigation: None,
            tab: None,
        }
    }

    pub(super) async fn publish(
        &mut self,
        notifications: Vec<DesktopNotification>,
        block_events: Vec<BlockEvent>,
        state: &WorkspaceState,
        preferred_session: &mut Option<String>,
        draining: bool,
        updates: &async_channel::Sender<WorkspaceUpdate>,
    ) {
        let changed = state != self.last.as_ref();
        if changed {
            *preferred_session = state.view.as_ref().map(|view| view.session_id.clone());
            self.last = Arc::new(state.clone());
        }
        // Even a refused drag needs the authoritative geometry before its receipt.
        if !draining && (changed || !self.geometry.is_empty()) {
            let _ = updates
                .send(WorkspaceUpdate::Snapshot(self.last.clone()))
                .await;
        }
        // Tabs must follow the snapshot. Honor a completed tab operation even on shutdown.
        if let Some(update) = self.tab.take() {
            let _ = updates.send(update).await;
        }
        let focus = self.focus.take();
        let navigation = self.navigation.take();
        if draining {
            self.geometry.clear();
            return;
        }
        if !notifications.is_empty() {
            let _ = updates
                .send(WorkspaceUpdate::Notifications(notifications))
                .await;
        }
        if !block_events.is_empty() {
            let _ = updates
                .send(WorkspaceUpdate::BlockEvents(block_events))
                .await;
        }
        for request in self.geometry.drain(..) {
            let _ = updates
                .send(WorkspaceUpdate::GeometrySettled { request })
                .await;
        }
        if let Some(request) = focus {
            let _ = updates
                .send(WorkspaceUpdate::FocusSettled { request })
                .await;
        }
        if let Some((token, restored)) = navigation {
            let _ = updates
                .send(WorkspaceUpdate::NavigationSettled { token, restored })
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Publication, WorkspaceUpdate};
    use rex_api::workspace::{BlockEvent, DesktopNotification, SessionView, WorkspaceState};
    use std::sync::Arc;

    #[tokio::test]
    async fn unchanged_state_reuses_the_snapshot_for_coalesced_geometry_only() {
        let (tx, rx) = async_channel::bounded(8);
        let initial = Arc::new(WorkspaceState::default());
        let mut publication = Publication::new(initial.clone());
        let mut preferred = None;
        publication.geometry.extend([7, 8]);
        for _ in 0..2 {
            publication
                .publish(vec![], vec![], &initial, &mut preferred, false, &tx)
                .await;
        }
        assert!(
            matches!(rx.try_recv(), Ok(WorkspaceUpdate::Snapshot(state)) if Arc::ptr_eq(&state, &initial))
        );
        for expected in [7, 8] {
            assert!(
                matches!(rx.try_recv(), Ok(WorkspaceUpdate::GeometrySettled { request }) if request == expected)
            );
        }
        assert!(rx.is_empty());
    }

    #[tokio::test]
    async fn reconciled_state_precedes_tab_events_and_receipts() {
        let (tx, rx) = async_channel::bounded(16);
        let mut publication = Publication::new(Arc::default());
        let mut preferred = None;
        let mut state = WorkspaceState::default();
        state.view = Some(SessionView {
            session_id: "s".into(),
            revision: 1,
            label: String::new(),
            active_window_id: None,
            windows: vec![],
        });
        let notifications = vec![DesktopNotification {
            seq: 1,
            session: "s".into(),
            block: "b".into(),
            title: "ready".into(),
            body: String::new(),
        }];
        let events = vec![BlockEvent {
            seq: 2,
            session: "s".into(),
            block: "b".into(),
            creator: "shell".into(),
            name: "changed".into(),
            payload: serde_json::Value::Null,
        }];
        publication.tab = Some(WorkspaceUpdate::LocalTabCreated("tab".into()));
        publication.geometry.push(3);
        publication.focus = Some(4);
        publication.navigation = Some((5, false));
        publication
            .publish(notifications, events, &state, &mut preferred, false, &tx)
            .await;
        publication
            .publish(vec![], vec![], &state, &mut preferred, false, &tx)
            .await;

        assert_eq!(preferred.as_deref(), Some("s"));
        assert!(
            matches!(rx.try_recv(), Ok(WorkspaceUpdate::Snapshot(snapshot)) if *snapshot == state)
        );
        assert!(matches!(rx.try_recv(), Ok(WorkspaceUpdate::LocalTabCreated(id)) if id == "tab"));
        assert!(matches!(
            rx.try_recv(),
            Ok(WorkspaceUpdate::Notifications(_))
        ));
        assert!(matches!(rx.try_recv(), Ok(WorkspaceUpdate::BlockEvents(_))));
        assert!(matches!(
            rx.try_recv(),
            Ok(WorkspaceUpdate::GeometrySettled { request: 3 })
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(WorkspaceUpdate::FocusSettled { request: 4 })
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(WorkspaceUpdate::NavigationSettled {
                token: 5,
                restored: false
            })
        ));
        assert!(rx.is_empty());
    }

    #[tokio::test]
    async fn draining_delivers_only_the_tab_and_consumes_pending_receipts() {
        let (tx, rx) = async_channel::bounded(8);
        let mut publication = Publication::new(Arc::default());
        let mut state = WorkspaceState::default();
        state.client_id = Some("connected".into());
        let mut preferred = Some("old".into());
        publication.tab = Some(WorkspaceUpdate::PaneTornOut("torn".into()));
        publication.geometry.push(1);
        publication.focus = Some(2);
        publication.navigation = Some((3, true));
        publication
            .publish(vec![], vec![], &state, &mut preferred, true, &tx)
            .await;
        assert!(preferred.is_none());
        assert!(matches!(rx.try_recv(), Ok(WorkspaceUpdate::PaneTornOut(id)) if id == "torn"));
        publication
            .publish(vec![], vec![], &state, &mut preferred, false, &tx)
            .await;
        assert!(rx.is_empty());
    }
}
