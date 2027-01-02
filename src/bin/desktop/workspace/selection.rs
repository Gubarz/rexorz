//! Local focus and visibility rules shared by rendering, input and pane reconciliation.
use rex_api::workspace::{FocusTarget, LayoutNode, SessionView, WorkspaceBlock, WorkspaceWindow};
use std::collections::HashMap;

#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    Workspace,
    // A detached window can temporarily have no selected tab.
    Pinned(Option<&'a str>),
}

#[derive(Default)]
struct Targets {
    tab: Option<String>,
    pane: Option<String>,
}

impl Targets {
    fn select(&mut self, target: FocusTarget) {
        match target {
            FocusTarget::Tab(id) => {
                self.tab = Some(id);
                self.pane = None;
            }
            FocusTarget::Pane(id) => self.pane = Some(id),
        }
    }
}

#[derive(Default)]
pub(super) struct Focus {
    pending: Targets,
    observer: Targets,
    request: u64,
}

#[derive(Default)]
pub(super) struct Panes<'a> {
    pub(super) visible: Vec<(&'a WorkspaceBlock, [f32; 4])>,
    pub(super) active: Option<&'a str>,
}

impl Focus {
    pub(super) fn enqueue(
        &mut self,
        target: FocusTarget,
        send: impl FnOnce(FocusTarget, u64) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let request = self.request.wrapping_add(1);
        send(target.clone(), request)?;
        self.request = request;
        self.pending.select(target);
        Ok(())
    }

    pub(super) fn observe(&mut self, target: FocusTarget) {
        self.observer.select(target);
    }

    pub(super) fn preserve_tab(&mut self, tab: Option<String>) {
        self.observer.tab = tab;
    }

    pub(super) fn clear_pending(&mut self) {
        self.pending = Targets::default();
    }

    pub(super) fn session_changed(&mut self) {
        self.clear_pending();
        self.observer = Targets::default();
    }

    pub(super) fn settle(&mut self, request: u64) -> bool {
        if request != self.request {
            return false;
        }
        self.clear_pending();
        true
    }

    // Background retention follows settled focus, never an outstanding request.
    pub(super) fn warm_tab<'a>(&'a self, view: Option<&'a SessionView>) -> Option<&'a str> {
        self.observer
            .tab
            .as_deref()
            .or_else(|| view?.active_window_id.as_deref())
    }

    pub(super) fn tab<'a, T>(
        &self,
        view: &'a SessionView,
        scope: Scope<'_>,
        detached: &HashMap<String, T>,
    ) -> Option<&'a WorkspaceWindow> {
        if let Scope::Pinned(selected) = scope {
            let id = selected?;
            return view.windows.iter().find(|w| w.window_id == id);
        }
        let preferred = self.pending.tab.as_ref().or(self.observer.tab.as_ref());
        let mut first = None;
        let mut active = None;
        for tab in &view.windows {
            let id = &tab.window_id;
            if detached.contains_key(id) {
                continue;
            }
            if Some(id) == preferred {
                return Some(tab);
            }
            if Some(id) == view.active_window_id.as_ref() {
                active = Some(tab);
                if preferred.is_none() {
                    return active;
                }
            }
            first.get_or_insert(tab);
        }
        active.or(first)
    }

    pub(super) fn panes<'a>(&self, tab: Option<&'a WorkspaceWindow>) -> Panes<'a> {
        let Some(tab) = tab else {
            return Panes::default();
        };
        let visible = blocks(tab);
        let find = |id: &String| {
            visible
                .iter()
                .find_map(|&(b, _)| (b.block_id == *id).then_some(b.block_id.as_str()))
        };
        let active = self
            .pending
            .pane
            .as_ref()
            .or(self.observer.pane.as_ref())
            .and_then(find)
            .or_else(|| tab.focused_block_id.as_ref().and_then(find))
            .or_else(|| visible.first().map(|&(b, _)| b.block_id.as_str()));
        Panes { visible, active }
    }
}

pub(super) fn blocks(tab: &WorkspaceWindow) -> Vec<(&WorkspaceBlock, [f32; 4])> {
    let mut ordered = unzoomed_blocks(tab);
    if let Some(id) = &tab.zoomed_block_id
        && ordered.iter().any(|(block, _)| block.block_id == *id)
    {
        let overlay = tab.layers.iter().find(|layer| {
            layer.is_quick_terminal() && !layer.blocks.iter().any(|block| block.block_id == *id)
        });
        ordered.retain_mut(|(block, rect)| {
            if block.block_id == *id {
                *rect = [0., 0., 1., 1.];
                true
            } else {
                overlay.is_some_and(|layer| {
                    layer
                        .blocks
                        .iter()
                        .any(|item| item.block_id == block.block_id)
                })
            }
        });
        return ordered;
    }
    if let Some(zoomed) = &tab.tiled_zoomed_block_id
        && let Some(tiled) = tab.layers.iter().find(|layer| layer.kind == "tiled")
        && tiled.blocks.iter().any(|block| block.block_id == *zoomed)
    {
        ordered.retain_mut(|(block, rect)| {
            if block.block_id == *zoomed {
                *rect = [0., 0., 1., 1.];
                true
            } else {
                !tiled
                    .blocks
                    .iter()
                    .any(|other| other.block_id == block.block_id)
            }
        });
    }
    ordered
}

pub(super) fn unzoomed_blocks(tab: &WorkspaceWindow) -> Vec<(&WorkspaceBlock, [f32; 4])> {
    fn leaves<'a>(
        node: &'a LayoutNode,
        blocks: &'a [WorkspaceBlock],
        out: &mut Vec<(&'a WorkspaceBlock, [f32; 4])>,
    ) {
        if let Some(id) = &node.block_id {
            if let Some(block) = blocks.iter().find(|b| b.block_id == *id) {
                out.push((block, node.rect));
            }
        } else if let Some(split) = &node.split {
            leaves(&split.before, blocks, out);
            leaves(&split.after, blocks, out);
        }
    }
    let mut ordered = Vec::new();
    for layer in &tab.layers {
        if layer.state.as_deref() != Some("minimized")
            && let Some(root) = &layer.layout
        {
            leaves(root, &layer.blocks, &mut ordered);
        }
    }
    ordered
}

#[cfg(test)]
mod tests {
    use super::{Focus, Scope};
    use rex_api::workspace::{FocusTarget, SessionView, WorkspaceWindow};
    use serde_json::{from_value, json};
    use std::collections::HashMap;

    #[test]
    fn only_the_latest_successful_focus_request_can_clear_the_pending_target() -> anyhow::Result<()>
    {
        let mut focus = Focus::default();
        focus.enqueue(FocusTarget::Tab("t".into()), |_, id| {
            assert_eq!(id, 1);
            Ok(())
        })?;
        focus.enqueue(FocusTarget::Pane("p".into()), |_, id| {
            assert_eq!(id, 2);
            Ok(())
        })?;
        assert!(!focus.settle(1));
        let failed = focus.enqueue(FocusTarget::Tab("other".into()), |_, _| {
            anyhow::bail!("connection closed")
        });
        assert!(failed.is_err());
        assert_eq!(focus.pending.tab.as_deref(), Some("t"));
        assert_eq!(focus.pending.pane.as_deref(), Some("p"));
        assert!(focus.settle(2));
        assert!(focus.pending.tab.is_none());
        assert!(focus.pending.pane.is_none());
        Ok(())
    }

    #[test]
    fn workspace_skips_detached_tabs_but_pinned_windows_ignore_local_focus() -> anyhow::Result<()> {
        let view: SessionView = from_value(json!({
            "session_id":"s", "revision":1, "active_window_id":"server",
            "windows":[
                {"window_id":"first","layers":[]},
                {"window_id":"server","layers":[]},
                {"window_id":"observer","layers":[]},
                {"window_id":"next","layers":[]}
            ]
        }))?;
        let selected = |focus: &Focus, scope: Scope<'_>, detached: &HashMap<String, ()>| {
            focus
                .tab(&view, scope, detached)
                .map(|tab| tab.window_id.as_str())
        };
        let mut detached = HashMap::new();
        let mut focus = Focus::default();
        focus.observe(FocusTarget::Tab("observer".into()));
        assert_eq!(
            selected(&focus, Scope::Workspace, &detached),
            Some("observer")
        );
        focus.enqueue(FocusTarget::Tab("next".into()), |_, _| Ok(()))?;
        assert_eq!(selected(&focus, Scope::Workspace, &detached), Some("next"));
        detached.insert("next".into(), ());
        assert_eq!(
            selected(&focus, Scope::Workspace, &detached),
            Some("server")
        );
        detached.insert("server".into(), ());
        assert_eq!(selected(&focus, Scope::Workspace, &detached), Some("first"));
        assert_eq!(
            selected(&focus, Scope::Pinned(Some("server")), &detached),
            Some("server")
        );
        assert_eq!(selected(&focus, Scope::Pinned(None), &detached), None);
        Ok(())
    }

    fn tab() -> WorkspaceWindow {
        let layer = |id: &str, kind: &str, label: &str| {
            json!({
                "layer_id":id, "kind":kind, "bounds":[0,0,1,1],
                "layout":{"rect":[0,0,0.5,1], "block_id":id},
                "blocks":[{"block_id":id,"label":label,"creator_name":"com.superlogical.terminal"}]
            })
        };
        from_value(json!({
            "window_id":"t", "focused_block_id":"float",
            "layers":[layer("first","tiled",""),layer("float","floating",""),layer("quick","floating","Quick Terminal")]
        })).unwrap()
    }

    #[test]
    fn only_visible_panes_can_override_server_focus() -> anyhow::Result<()> {
        let mut tab = tab();
        let mut focus = Focus::default();
        assert_eq!(focus.panes(Some(&tab)).active, Some("float"));
        focus.observe(FocusTarget::Pane("first".into()));
        assert_eq!(focus.panes(Some(&tab)).active, Some("first"));
        focus.enqueue(FocusTarget::Pane("quick".into()), |_, _| Ok(()))?;
        assert_eq!(focus.panes(Some(&tab)).active, Some("quick"));
        tab.layers[2].state = Some("minimized".into());
        assert_eq!(focus.panes(Some(&tab)).active, Some("float"));
        assert!(focus.settle(1));
        assert_eq!(focus.panes(Some(&tab)).active, Some("first"));
        focus.observe(FocusTarget::Tab("t".into()));
        assert_eq!(focus.panes(Some(&tab)).active, Some("float"));
        tab.layers[1].state = Some("minimized".into());
        assert_eq!(focus.panes(Some(&tab)).active, Some("first"));
        Ok(())
    }

    #[test]
    fn full_zoom_keeps_only_the_quick_terminal_overlay() {
        let mut tab = tab();
        let focus = Focus::default();
        tab.tiled_zoomed_block_id = Some("first".into());
        let tiled = focus.panes(Some(&tab));
        assert_eq!(tiled.visible.len(), 3);
        assert_eq!(tiled.visible[0].1, [0., 0., 1., 1.]);
        assert_eq!(tiled.active, Some("float"));
        tab.zoomed_block_id = Some("first".into());
        let full = focus.panes(Some(&tab));
        assert_eq!(full.visible.len(), 2);
        assert_eq!(full.visible[1].0.block_id, "quick");
        assert_eq!(full.active, Some("first"));
    }
}
