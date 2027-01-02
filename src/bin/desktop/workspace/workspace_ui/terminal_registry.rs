//! Per-host terminal mounts and the state that survives a worker's eviction.
use super::reconciliation::{PaneAction, PanePlan, plan_panes};
use crate::terminal::{grid::GridFrame, terminal_pane::TerminalPane, worker::OutputWatch};
use gpui::{App, Entity, Window};
use rex_api::workspace::{WorkspaceState, WorkspaceWindow};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

const MAX_SCREENS: usize = 32;
const MAX_SAVED_CELLS: u64 = 262_144;
const MAX_BACKGROUND_PANES: usize = 4;

#[derive(Default)]
pub(super) struct TerminalRegistry {
    mounted: HashMap<String, Entity<TerminalPane>>,
    watches: HashMap<String, HashMap<String, Arc<OutputWatch>>>,
    recent: VecDeque<String>,
    saved: VecDeque<(String, GridFrame)>,
    errors: HashMap<String, String>,
}

pub(super) struct Mounts {
    pub(super) ids: Vec<String>,
    pub(super) remount_focused: bool,
}

enum Retention<'a> {
    Foreground(&'a PanePlan<'a>),
    Background(&'a HashSet<String>),
}

/// Each background host draws from the same window budget in activation order.
pub(super) struct WarmBudget(usize);

impl WarmBudget {
    pub(super) fn new(enabled: bool) -> Self {
        Self(if enabled { MAX_BACKGROUND_PANES } else { 0 })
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

impl TerminalRegistry {
    pub(super) fn get(&self, block: &str) -> Option<&Entity<TerminalPane>> {
        self.mounted.get(block)
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&str, &Entity<TerminalPane>)> {
        self.mounted.iter().map(|(id, pane)| (id.as_str(), pane))
    }

    pub(super) fn error(&self, block: &str) -> Option<&str> {
        self.errors.get(block).map(String::as_str)
    }

    pub(super) fn has_unseen_output(&self, session: &str, block: &str) -> bool {
        self.watches
            .get(session)
            .and_then(|watches| watches.get(block))
            .is_some_and(|watch| watch.is_unseen())
    }

    pub(super) fn presentable(&self, block: &str, cx: &App) -> bool {
        self.errors.contains_key(block)
            || self
                .get(block)
                .is_some_and(|pane| pane.read(cx).displayed_frame().is_some())
            || self.saved.iter().any(|(id, _)| id == block)
    }

    pub(super) fn can_present_input(
        &self,
        focused: Option<&str>,
        window: &Window,
        cx: &App,
    ) -> bool {
        self.errors.is_empty()
            && focused
                .and_then(|id| self.get(id))
                .is_some_and(|pane| pane.read(cx).can_present_focused_input(window))
            && self.mounted.values().all(|entity| {
                let pane = entity.read(cx);
                !pane.visible || pane.frame.is_some()
            })
    }

    pub(super) fn session_changed(&mut self) {
        self.mounted.clear();
        self.recent.clear();
        self.saved.clear();
        self.errors.clear();
    }

    pub(super) fn disconnected(&mut self) {
        self.session_changed();
        self.watches.clear();
    }

    pub(super) fn reconcile(
        &mut self,
        state: Option<&WorkspaceState>,
        visible: &HashSet<String>,
        live: &HashSet<&str>,
        focused: Option<&str>,
        cx: &mut App,
    ) -> Mounts {
        if let Some(state) = state {
            self.prune_watches(state, |id| live.contains(id));
        }
        let plan = plan_panes(
            visible,
            live,
            self.iter().map(|(id, pane)| (id, pane.read(cx).visible)),
            &self.recent,
        );
        self.saved.retain(|(id, _)| live.contains(id.as_str()));
        self.apply_retention(&Retention::Foreground(&plan), cx);
        self.prepare_mounts(plan, visible, focused)
    }

    fn prepare_mounts(
        &mut self,
        mut plan: PanePlan<'_>,
        visible: &HashSet<String>,
        focused: Option<&str>,
    ) -> Mounts {
        let remount_focused = plan.remounts_focus(focused);
        self.recent = plan.recent;
        self.errors.retain(|id, _| visible.contains(id));
        plan.mount.retain(|id| !self.errors.contains_key(id));
        Mounts {
            ids: plan.mount,
            remount_focused,
        }
    }

    pub(super) fn record_mount(
        &mut self,
        session: &str,
        id: &str,
        result: anyhow::Result<Entity<TerminalPane>>,
        cx: &mut App,
    ) -> Option<&Entity<TerminalPane>> {
        let pane = match result {
            Ok(pane) => pane,
            Err(error) => {
                self.errors.insert(id.to_owned(), format!("{error:#}"));
                return None;
            }
        };
        if let Some(frame) = self.take_screen(id) {
            pane.update(cx, |pane, _| pane.restore_screen(frame));
        }
        self.watches
            .entry(session.to_owned())
            .or_default()
            .insert(id.to_owned(), pane.read(cx).output_watch.clone());
        Some(
            self.mounted
                .entry(id.to_owned())
                .insert_entry(pane)
                .into_mut(),
        )
    }

    pub(super) fn background_snapshot(&mut self, state: &WorkspaceState) {
        let live = |id: &str| {
            state
                .view
                .iter()
                .flat_map(|view| &view.windows)
                .flat_map(|tab| &tab.layers)
                .flat_map(|layer| &layer.blocks)
                .any(|block| block.block_id == id)
        };
        self.mounted.retain(|id, _| live(id));
        self.prune_watches(state, live);
    }

    fn prune_watches(&mut self, state: &WorkspaceState, live: impl Fn(&str) -> bool) {
        // Only the selected session supplies a complete set of live blocks.
        self.watches.retain(|session, watches| {
            if state
                .view
                .as_ref()
                .is_some_and(|v| &v.session_id == session)
            {
                watches.retain(|block, _| live(block));
            }
            !watches.is_empty() && state.sessions.iter().any(|s| &s.session_id == session)
        });
    }

    pub(super) fn keep_warm(
        &mut self,
        focused: Option<&str>,
        active: Option<&WorkspaceWindow>,
        budget: &mut WarmBudget,
        cx: &mut App,
    ) {
        let visible = active
            .into_iter()
            .flat_map(|tab| &tab.layers)
            .flat_map(|layer| &layer.blocks)
            .map(|block| block.block_id.as_str());
        let order = focused
            .into_iter()
            .chain(visible)
            .chain(self.recent.iter().map(String::as_str))
            .chain(self.mounted.keys().map(String::as_str))
            .filter(|id| self.mounted.contains_key(*id));
        let keep = budget.reserve(order);
        self.apply_retention(&Retention::Background(&keep), cx);
    }

    fn apply_retention(&mut self, policy: &Retention<'_>, cx: &mut App) {
        self.mounted.retain(|id, pane| {
            let action = match policy {
                Retention::Foreground(plan) => plan.action(id),
                Retention::Background(keep) if keep.contains(id) => return true,
                Retention::Background(_) => PaneAction::Retire,
            };
            match action {
                PaneAction::KeepVisible | PaneAction::KeepWarm => {
                    let visible = action == PaneAction::KeepVisible;
                    if pane.read(cx).visible != visible {
                        pane.update(cx, |pane, cx| pane.set_tab_visible(visible, cx));
                    }
                    true
                }
                PaneAction::Retire => {
                    if let Some(frame) = pane.read(cx).displayed_frame() {
                        self.saved
                            .push_front((id.clone(), frame.for_saved_screen()));
                    }
                    false
                }
                PaneAction::RemoveClosed => false,
            }
        });
        self.trim_screens();
    }

    fn take_screen(&mut self, id: &str) -> Option<GridFrame> {
        let index = self.saved.iter().position(|(block, _)| block == id)?;
        self.saved.remove(index).map(|(_, frame)| frame)
    }

    fn trim_screens(&mut self) {
        self.saved.truncate(MAX_SCREENS);
        let mut cells = 0;
        self.saved.retain(|(_, frame)| {
            let count = u64::from(frame.rows) * u64::from(frame.cols);
            if cells + count > MAX_SAVED_CELLS {
                return false;
            }
            cells += count;
            true
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{TerminalRegistry, WarmBudget, plan_panes};
    use crate::terminal::grid::GridRenderer;
    use ghostty_vt::{Terminal, terminal::Options};
    use rex_api::workspace::{SessionInfo, WorkspaceState};
    use std::{
        collections::{HashMap, HashSet},
        sync::Arc,
    };

    #[test]
    fn snapshot_prunes_blocks_only_in_the_selected_session() {
        let mut state = WorkspaceState::default();
        state.sessions = ["current", "other"]
            .map(|id| SessionInfo {
                session_id: id.into(),
                label: String::new(),
            })
            .into();
        state.view = Some(
            serde_json::from_value(serde_json::json!({
                "session_id": "current", "revision": 1,
                "windows": [{"window_id":"tab", "layers":[{
                    "layer_id":"layer", "kind":"tiled", "bounds":[0,0,1,1],
                    "blocks":[{"block_id":"live"}]
                }]}]
            }))
            .unwrap(),
        );
        let mut registry = TerminalRegistry::default();
        for session in ["current", "other", "removed"] {
            registry.watches.insert(
                session.into(),
                HashMap::from([
                    ("live".into(), Arc::default()),
                    ("unknown".into(), Arc::default()),
                ]),
            );
        }

        registry.background_snapshot(&state);
        assert_eq!(registry.watches["current"].len(), 1);
        assert!(registry.watches["current"].contains_key("live"));
        assert_eq!(registry.watches["other"].len(), 2);
        assert!(!registry.watches.contains_key("removed"));

        registry.session_changed();
        assert_eq!(registry.watches.len(), 2);
        registry.disconnected();
        assert!(registry.watches.is_empty());
    }

    #[test]
    fn background_panes_use_one_budget_and_distinct_host_scopes() {
        let mut budget = WarmBudget::new(true);
        let first = budget.reserve(["same-id", "same-id", "second"].into_iter());
        let second = budget.reserve(["same-id", "third", "fourth"].into_iter());
        assert_eq!(first, HashSet::from(["same-id".into(), "second".into()]));
        assert_eq!(second, HashSet::from(["same-id".into(), "third".into()]));
        assert!(budget.reserve(["fifth"].into_iter()).is_empty());
        assert!(
            WarmBudget::new(false)
                .reserve(["first"].into_iter())
                .is_empty()
        );
    }

    #[test]
    fn failed_mount_is_retried_only_after_the_pane_leaves_view() {
        let mut registry = TerminalRegistry::default();
        let live = HashSet::from(["shell"]);
        let visible = HashSet::from(["shell".to_owned()]);
        registry.errors.insert("shell".into(), "failed".into());
        let plan = plan_panes(&visible, &live, [], &registry.recent);
        assert!(registry.prepare_mounts(plan, &visible, None).ids.is_empty());
        assert_eq!(registry.error("shell"), Some("failed"));

        let hidden = HashSet::new();
        let plan = plan_panes(&hidden, &live, [], &registry.recent);
        registry.prepare_mounts(plan, &hidden, None);
        assert_eq!(registry.error("shell"), None);
        let plan = plan_panes(&visible, &live, [], &registry.recent);
        let mounts = registry.prepare_mounts(plan, &visible, Some("shell"));
        assert_eq!(mounts.ids, ["shell"]);
        assert!(mounts.remount_focused);
    }

    #[test]
    fn saved_screens_respect_both_budgets_and_restore_once() -> anyhow::Result<()> {
        let terminal = Terminal::new(Options {
            cols: 4,
            rows: 2,
            ..Default::default()
        })?;
        let mut frame = GridRenderer::new()?.capture(&terminal)?;
        let mut registry = TerminalRegistry::default();
        for id in 0..33 {
            registry.saved.push_front((id.to_string(), frame.clone()));
        }
        registry.trim_screens();
        assert_eq!(registry.saved.len(), 32);
        assert!(registry.take_screen("0").is_none());
        assert!(registry.take_screen("32").is_some());
        assert!(registry.take_screen("32").is_none());

        // Only the dimensions enter the cell budget.
        frame.cols = 512;
        frame.rows = 512;
        registry.saved.push_front(("full".into(), frame));
        registry.trim_screens();
        assert_eq!(registry.saved.len(), 1);
        assert!(registry.take_screen("full").is_some());
        Ok(())
    }
}
