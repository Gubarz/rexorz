use super::*;

impl Workspace {
    pub(super) async fn operate_tabs(
        &mut self,
        session: &str,
        ids: &[String],
        operation: TabOperation,
    ) -> Result<()> {
        let view = self.layout_view(session).await?;
        let selected: HashSet<_> = ids.iter().map(String::as_str).collect();
        let mut windows: Vec<_> = view
            .windows
            .iter()
            .filter(|window| selected.contains(window.window_id.as_str()))
            .collect();
        if selected.is_empty() || windows.len() != selected.len() {
            return Err(stale().into());
        }
        match operation {
            TabOperation::Reorder(before) => {
                if let Some(before) = &before {
                    if selected.contains(before.as_str()) {
                        return Ok(());
                    }
                    tab(&view, before)?;
                }
                for window in windows {
                    self.rpc("session.move_window", json!({"session_id":session,"window_id":window.window_id,"before_window_id":before})).await?;
                }
            }
            TabOperation::Close(confirmed) => {
                if let Some(expected) = &confirmed {
                    let actual: HashSet<_> = windows
                        .iter()
                        .flat_map(|w| pane_ids(w))
                        .map(str::to_owned)
                        .collect();
                    if actual != *expected {
                        return Err(stale().into());
                    }
                }
                if confirmed.is_none()
                    && let [window] = windows.as_slice()
                {
                    let args = json!({"session_id":session,"window_id":window.window_id});
                    self.undoable_close("session.close_window", args).await?;
                } else {
                    // Rex cannot close a window conditionally. Panes can arrive or
                    // move while attaching to a session or closing earlier tabs.
                    let mut closed = false;
                    for window in windows {
                        for block in pane_ids(window) {
                            if closed {
                                let current = self.layout_view(session).await?;
                                if !tab(&current, &window.window_id)
                                    .is_ok_and(|tab| pane_ids(tab).any(|id| id == block))
                                {
                                    continue;
                                }
                            }
                            let args = json!({"session_id":session,"block_id":block});
                            self.undoable_close("block.close", args).await?;
                            closed = true;
                        }
                    }
                }
            }
            TabOperation::Transfer { to } => {
                if session == to || !self.state.server.supports_window_transfer() {
                    return Err(stale().into());
                }
                for window in windows {
                    self.rpc("session.transfer_window", json!({"session_id":session,"window_id":window.window_id,"to_session_id":to,"focus":false})).await?;
                }
            }
            TabOperation::Merge {
                destination,
                anchor,
                direction,
            } => {
                let destination = tab(&view, &destination)?;
                if selected.contains(destination.window_id.as_str())
                    || !destination.layers.iter().any(|layer| {
                        layer.kind == "tiled"
                            && layer.blocks.iter().any(|pane| pane.block_id == anchor)
                    })
                {
                    return Err(stale().into());
                }
                if direction.split_position().1 == "after" {
                    windows.reverse();
                }
                for movement in merge_plan(&windows, &anchor, direction)? {
                    self.move_block(Some(session), movement).await?;
                }
                self.rpc(
                    "session.focus_window",
                    json!({"session_id":session,"window_id":destination.window_id}),
                )
                .await?;
            }
        }
        self.reconcile(true, true).await
    }

    pub(super) async fn transfer_pane(
        &mut self,
        session: &str,
        window: &str,
        block: &str,
        to_session: &str,
        to_window: &str,
        placement: Option<(String, super::super::Direction)>,
    ) -> Result<()> {
        let crosses_session = session != to_session;
        if (crosses_session && !self.state.server.supports_window_transfer()) || window == to_window
        {
            return Err(stale().into());
        }
        let source_view = self.layout_view(session).await?;
        let source = tab(&source_view, window)?;
        if !pane_ids(source).any(|id| id == block) {
            return Err(stale().into());
        }
        if !crosses_session {
            let movement =
                pane_transfer_args(tab(&source_view, to_window)?, block, placement.as_ref())?;
            self.move_block(Some(to_session), movement).await?;
            return self.reconcile(true, true).await;
        }
        let destination = self.layout_view(to_session).await?;
        pane_transfer_args(tab(&destination, to_window)?, block, placement.as_ref())?;
        let transfer_window = self.isolate_pane(session, source, block).await?;
        let source = self.layout_view(session).await?;
        if !pane_ids(tab(&source, &transfer_window)?).eq([block]) {
            return Err(stale().into());
        }
        self.rpc(
            "session.transfer_window",
            json!({"session_id":session,"window_id":transfer_window,"to_session_id":to_session}),
        )
        .await?;
        let destination = self.layout_view(to_session).await?;
        let destination = tab(&destination, to_window)
            .context("The pane is in a separate tab in the destination session")?;
        let movement = pane_transfer_args(destination, block, placement.as_ref())?;
        self.move_block(Some(to_session), movement)
            .await
            .context("Could not confirm placement in the destination tab")?;
        self.reconcile(true, true).await
    }

    /// Give a dragged tile its own tab and return the exact tab to detach.
    pub async fn tear_out_pane(
        &mut self,
        session: &str,
        window: &str,
        block: &str,
    ) -> Result<String> {
        if self
            .state
            .view
            .as_ref()
            .is_none_or(|v| v.session_id != session)
        {
            return Err(stale().into());
        }
        let view = self.layout_view(session).await?;
        let source = tab(&view, window)?;
        if source.zoomed_block_id.is_some()
            || !source.layers.iter().any(|layer| {
                layer.kind == "tiled" && layer.blocks.iter().any(|pane| pane.block_id == block)
            })
        {
            return Err(stale().into());
        }
        let id = self.isolate_pane(session, source, block).await?;
        // Moving the focused block activates its destination. The new client is
        // pinned to that tab, so leave the original client on its previous tab.
        if id != window
            && let Some(active) = view.active_window_id
        {
            self.rpc(
                "session.focus_window",
                json!({"session_id": session, "window_id": active}),
            )
            .await?;
        }
        self.reconcile(false, true).await?;
        let current = self.state.view.as_ref().ok_or_else(stale)?;
        if current.session_id != session || !pane_ids(tab(current, &id)?).eq([block]) {
            return Err(stale().into());
        }
        Ok(id)
    }

    async fn isolate_pane(
        &mut self,
        session: &str,
        source: &WorkspaceWindow,
        block: &str,
    ) -> Result<String> {
        if pane_ids(source).count() == 1 {
            return Ok(source.window_id.clone());
        }
        // Rex requires a fresh anchor in a new tab. Avoid starting a spare shell.
        let (_, created) = self.rpc(
            "session.new_window",
            json!({"session_id":session,"focus":false,"layout":{"block":{"flavor":"com.superlogical.fs.fs"}}}),
        ).await?;
        let placeholder = created["block_ids"][0]
            .as_str()
            .context("Missing temporary block")?;
        let moved = self
            .move_block(Some(session), MoveBlock::anchor(block, placeholder))
            .await;
        if moved.is_ok() || moved.as_ref().is_err_and(|e| e.rejection().is_some()) {
            self.rpc(
                "block.close",
                json!({"session_id":session,"block_id":placeholder}),
            )
            .await?;
        }
        moved?;
        Ok(created["window_id"]
            .as_str()
            .context("Missing destination tab")?
            .to_owned())
    }
}

fn pane_transfer_args<'a>(
    destination: &'a WorkspaceWindow,
    block: &'a str,
    placement: Option<&'a (String, super::super::Direction)>,
) -> Result<MoveBlock<'a>> {
    if let Some((anchor, direction)) = placement {
        if !pane_ids(destination).any(|pane| pane == anchor) {
            return Err(stale().into());
        }
        return Ok(MoveBlock::anchor(block, anchor).edge(*direction));
    }
    let anchor = destination
        .focused_block_id
        .as_deref()
        .filter(|id| pane_ids(destination).any(|pane| pane == *id))
        .or_else(|| pane_ids(destination).next())
        .context("The destination tab has no pane to split beside")?;
    Ok(MoveBlock::anchor(block, anchor))
}

fn first_leaf(node: &LayoutNode) -> Result<&str> {
    if let Some(block) = &node.block_id {
        return Ok(block);
    }
    let split = node.split.as_ref().ok_or_else(stale)?;
    first_leaf(&split.before)
}

fn graft_splits<'a>(node: &'a LayoutNode, plan: &mut Vec<MoveBlock<'a>>) -> Result<()> {
    if let Some(split) = &node.split {
        let anchor = first_leaf(&split.before)?;
        let block = first_leaf(&split.after)?;
        plan.push(MoveBlock::anchor(block, anchor).after(&split.direction, split.ratio));
        graft_splits(&split.before, plan)?;
        graft_splits(&split.after, plan)?;
    }
    Ok(())
}

fn merge_plan<'a>(
    windows: &[&'a WorkspaceWindow],
    anchor: &'a str,
    direction: super::super::Direction,
) -> Result<Vec<MoveBlock<'a>>> {
    let mut plan = Vec::new();
    for window in windows {
        let start = plan.len();
        for root in window
            .layers
            .iter()
            .filter_map(|layer| layer.layout.as_ref())
        {
            plan.push(MoveBlock::anchor(first_leaf(root)?, anchor).edge(direction));
            graft_splits(root, &mut plan)?;
        }
        let moved: HashSet<_> = plan[start..]
            .iter()
            .map(|movement| movement.block_id)
            .collect();
        let expected: HashSet<_> = pane_ids(window).collect();
        if expected.is_empty() || moved != expected || plan.len() - start != expected.len() {
            return Err(stale().into());
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::{merge_plan, pane_transfer_args};
    use crate::workspace::{Direction, WorkspaceWindow};
    use serde_json::json;

    #[test]
    fn pane_transfer_targets() -> crate::Result<()> {
        let mut tab: WorkspaceWindow = serde_json::from_value(json!({
            "window_id":"tab", "focused_block_id":"b",
            "layers":[{"layer_id":"tiles", "kind":"tiled", "bounds":[0,0,1,1],
                "blocks":[{"block_id":"a"},{"block_id":"b"}]}]
        }))?;
        assert_eq!(
            pane_transfer_args(&tab, "p", None)?.payload("destination"),
            json!({"session_id":"destination","block_id":"p","anchor_block_id":"b"})
        );
        let edge = ("a".into(), Direction::Up);
        assert_eq!(
            pane_transfer_args(&tab, "p", Some(&edge))?.payload("destination"),
            json!({"session_id":"destination","block_id":"p","anchor_block_id":"a",
                "direction":"vertical","side":"before"})
        );
        tab.layers[0].blocks.pop();
        assert_eq!(
            pane_transfer_args(&tab, "p", None)?.payload("destination"),
            json!({"session_id":"destination","block_id":"p","anchor_block_id":"a"})
        );
        tab.layers[0].blocks.clear();
        assert!(pane_transfer_args(&tab, "p", Some(&edge)).is_err());
        assert!(pane_transfer_args(&tab, "p", None).is_err());
        Ok(())
    }

    #[test]
    fn merge_preserves_nested_splits() -> crate::Result<()> {
        let mut tab: WorkspaceWindow = serde_json::from_value(json!({
            "window_id":"tab",
            "layers":[{"layer_id":"tiles", "kind":"tiled", "bounds":[0,0,1,1],
                "blocks":[{"block_id":"a"},{"block_id":"b"},{"block_id":"c"}],
                "layout":{"rect":[0,0,1,1],"split":{
                    "split_id":"outer","direction":"horizontal","ratio":0.35,
                    "before":{"rect":[0,0,0.35,1],"block_id":"a"},
                    "after":{"rect":[0.35,0,0.65,1],"split":{
                        "split_id":"inner","direction":"vertical","ratio":0.45,
                        "before":{"rect":[0.35,0,0.65,0.45],"block_id":"b"},
                        "after":{"rect":[0.35,0.45,0.65,0.55],"block_id":"c"}
                    }}
                }}
            }]
        }))?;
        let plan = merge_plan(&[&tab], "target", Direction::Left)?;
        let payloads: Vec<_> = plan
            .into_iter()
            .map(|movement| movement.payload("s"))
            .collect();
        assert_eq!(
            payloads,
            [
                json!({"session_id":"s","block_id":"a","anchor_block_id":"target",
                "direction":"horizontal","side":"before"}),
                json!({"session_id":"s","block_id":"b","anchor_block_id":"a",
                "direction":"horizontal","side":"after","ratio":0.35_f32}),
                json!({"session_id":"s","block_id":"c","anchor_block_id":"b",
                "direction":"vertical","side":"after","ratio":0.45_f32}),
            ]
        );
        tab.layers[0].blocks.pop();
        assert!(merge_plan(&[&tab], "target", Direction::Left).is_err());
        Ok(())
    }
}
