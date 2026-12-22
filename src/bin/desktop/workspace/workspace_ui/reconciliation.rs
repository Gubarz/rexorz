use std::collections::{HashMap, HashSet, VecDeque};

const MAX_HIDDEN_PANES: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaneAction {
    KeepVisible,
    KeepWarm,
    Retire,
    RemoveClosed,
}

pub(super) struct PanePlan<'a> {
    existing: HashMap<&'a str, PaneAction>,
    pub(super) recent: VecDeque<String>,
    pub(super) mount: Vec<String>,
}

impl PanePlan<'_> {
    pub(super) fn remounts_focus(&self, focused: Option<&str>) -> bool {
        // Reloading a plugin can replace its focus handle without changing its block ID.
        self.mount.iter().any(|id| Some(id.as_str()) == focused)
    }

    pub(super) fn action(&self, id: &str) -> PaneAction {
        self.existing
            .get(id)
            .copied()
            .unwrap_or(PaneAction::RemoveClosed)
    }
}

pub(super) fn plan_panes<'a, 'pane>(
    visible: &'a HashSet<String>,
    live: &HashSet<&'a str>,
    panes: impl IntoIterator<Item = (&'pane str, bool)>,
    recent: &VecDeque<String>,
) -> PanePlan<'a> {
    let mut existing = HashMap::new();
    let mut newly_hidden = VecDeque::new();
    for (id, was_visible) in panes {
        if let Some(id) = visible.get(id) {
            existing.insert(id.as_str(), PaneAction::KeepVisible);
        } else if let Some(&id) = live.get(id) {
            existing.insert(id, PaneAction::Retire);
            if was_visible {
                newly_hidden.push_front(id);
            }
        }
    }
    let recent = newly_hidden
        .into_iter()
        .chain(recent.iter().map(String::as_str))
        .filter(|id| {
            if let Some(action @ PaneAction::Retire) = existing.get_mut(*id) {
                *action = PaneAction::KeepWarm;
                true
            } else {
                false
            }
        })
        .take(MAX_HIDDEN_PANES)
        .map(str::to_owned)
        .collect();
    let mount = visible
        .iter()
        .filter(|id| !existing.contains_key(id.as_str()))
        .cloned()
        .collect();
    PanePlan {
        existing,
        recent,
        mount,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn visible(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn plugin_reload_restores_focus_only_when_the_focused_pane_is_remounted() {
        let shown = visible(&["shell", "plugin"]);
        let live = HashSet::from(["shell", "plugin"]);
        let plan = plan_panes(&shown, &live, [("shell", true)], &VecDeque::new());
        assert!(plan.remounts_focus(Some("plugin")));
        assert!(!plan.remounts_focus(Some("shell")));
        assert!(!plan.remounts_focus(None));
    }

    #[test]
    fn tab_round_trip_keeps_both_workers() {
        let live = HashSet::from(["first", "second"]);
        let shown = visible(&["second"]);
        let away = plan_panes(&shown, &live, [("first", true)], &VecDeque::new());
        assert_eq!(away.action("first"), PaneAction::KeepWarm);
        assert_eq!(away.mount, ["second"]);

        let shown = visible(&["first"]);
        let back = plan_panes(
            &shown,
            &live,
            [("first", false), ("second", true)],
            &away.recent,
        );
        assert_eq!(back.action("first"), PaneAction::KeepVisible);
        assert_eq!(back.action("second"), PaneAction::KeepWarm);
        assert!(back.mount.is_empty());
        assert_eq!(back.recent, ["second"]);
    }

    #[test]
    fn zoom_and_unzoom_keep_the_other_worker() {
        let live = HashSet::from(["left", "right"]);
        let shown = visible(&["right"]);
        let zoom = plan_panes(
            &shown,
            &live,
            [("left", true), ("right", true)],
            &VecDeque::new(),
        );
        assert_eq!(zoom.action("left"), PaneAction::KeepWarm);
        assert_eq!(zoom.action("right"), PaneAction::KeepVisible);
        assert!(zoom.mount.is_empty());

        let shown = visible(&["left", "right"]);
        let unzoom = plan_panes(
            &shown,
            &live,
            [("left", false), ("right", true)],
            &zoom.recent,
        );
        for id in live {
            assert_eq!(unzoom.action(id), PaneAction::KeepVisible);
        }
        assert!(unzoom.mount.is_empty());
        assert!(unzoom.recent.is_empty());
    }

    #[test]
    fn detached_tab_leaves_the_main_window_and_mounts_in_the_pinned_window() {
        let shown = visible(&["main"]);
        let main_window = plan_panes(
            &shown,
            &HashSet::from(["main"]),
            [("main", false), ("detached", true)],
            &VecDeque::new(),
        );
        assert_eq!(main_window.action("main"), PaneAction::KeepVisible);
        assert_eq!(main_window.action("detached"), PaneAction::RemoveClosed);
        assert!(main_window.mount.is_empty());
        assert!(main_window.recent.is_empty());

        let shown = visible(&["detached"]);
        let pinned = plan_panes(&shown, &HashSet::from(["detached"]), [], &VecDeque::new());
        assert_eq!(pinned.mount, ["detached"]);
        assert!(pinned.recent.is_empty());
    }

    #[test]
    fn only_live_evictions_save_frames_and_only_mounted_workers_use_the_budget() {
        let hidden: Vec<_> = (0..14).map(|i| format!("hidden-{i}")).collect();
        let ids: Vec<_> = hidden.iter().map(String::as_str).collect();
        let live = ids
            .iter()
            .copied()
            .chain(["shown", "just-hidden", "already-evicted"])
            .collect();
        let mut recent = VecDeque::from(hidden.clone());
        recent.push_front("already-evicted".into());
        recent.push_front("closed".into());
        let shown = visible(&["shown"]);
        let plan = plan_panes(
            &shown,
            &live,
            ids.iter().map(|&id| (id, false)).chain([
                ("shown", true),
                ("just-hidden", true),
                ("closed", false),
            ]),
            &recent,
        );
        assert_eq!(plan.action("shown"), PaneAction::KeepVisible);
        assert_eq!(plan.action("just-hidden"), PaneAction::KeepWarm);
        assert_eq!(plan.action("closed"), PaneAction::RemoveClosed);
        for id in &ids[..11] {
            assert_eq!(plan.action(id), PaneAction::KeepWarm);
        }
        for id in &ids[11..] {
            assert_eq!(plan.action(id), PaneAction::Retire);
        }
        assert_eq!(plan.recent.len(), MAX_HIDDEN_PANES);
        assert_eq!(plan.recent[0], "just-hidden");
        assert!(plan.mount.is_empty());
    }
}
