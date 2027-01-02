use super::{
    LayoutNode, SessionView, Workspace, WorkspaceBlock, WorkspaceWindow, keymap::KeymapLayer,
};
use crate::Result;
use crate::connection::RequestRejected;
use crate::error::Context;
use serde_json::{Value, json};
use std::collections::HashSet;

mod tabs;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabPosition {
    Backward,
    Forward,
}

impl TabPosition {
    pub fn resolve(self, from: usize, count: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        match self {
            Self::Backward => from.checked_sub(1),
            Self::Forward => (from < last).then_some(from + 1),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum LayoutAction {
    SplitOnHost {
        block: String,
        host: String,
        direction: super::Direction,
    },
    Tabs {
        session: String,
        windows: Vec<String>,
        operation: TabOperation,
    },
    RearrangePane {
        session: String,
        window: String,
        target_window: String,
        block: String,
        anchor: String,
        /// The center swaps the two tiles. An edge creates a split there.
        edge: Option<super::Direction>,
    },
    EditTile {
        window: String,
        block: String,
        edit: super::TileEdit,
    },
    Navigate {
        session: String,
        window: Option<String>,
        block: Option<String>,
    },
    RestoreNavigation {
        session: String,
        window: String,
        block: String,
        zoomed: Option<String>,
        tiled_zoomed: Option<String>,
    },
    Onboarding,
    OnboardingStep {
        block: String,
        step: String,
    },
    CloseSession {
        session: String,
        confirmed: Option<HashSet<String>>,
    },
    ApplyShortcuts(Vec<KeymapLayer>),
    ApplyKeymapDefaults(Vec<KeymapLayer>),
    MoveTab {
        window_id: String,
        position: TabPosition,
    },
    MovePane {
        window_id: String,
        block_id: String,
        destination: Option<String>,
    },
    TransferPane {
        session: String,
        window_id: String,
        block_id: String,
        to_session: String,
        to_window: String,
        placement: Option<(String, super::Direction)>,
    },
    AutoBalance {
        previous_splits: HashSet<String>,
        window_id: String,
        preserved: HashSet<String>,
    },
    Balance {
        window_id: String,
    },
    CloseOtherTabs {
        window_id: String,
        confirmed: Option<HashSet<String>>,
    },
    CloseOtherPanes {
        window_id: String,
        confirmed: Option<HashSet<String>>,
        block_id: String,
    },
    /// Transpose an aligned 2×2 leaf split node (row-major ↔ column-major) so
    /// either half of the shared parent seam can be resized independently.
    TransposeSplit {
        window_id: String,
        layer_id: String,
        split_id: String,
        after_arm: bool,
        ratio: f32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum TabOperation {
    Reorder(Option<String>),
    Close(Option<HashSet<String>>),
    Transfer {
        to: String,
    },
    Merge {
        destination: String,
        anchor: String,
        direction: super::Direction,
    },
}

impl LayoutAction {
    pub fn close_candidates<'a>(
        &self,
        view: &'a SessionView,
    ) -> Result<Vec<(&'a str, &'a WorkspaceBlock)>> {
        let (window, kept_block) = match self {
            Self::Tabs {
                session,
                windows,
                operation: TabOperation::Close(_),
            } if *session == view.session_id => {
                let mut targets = Vec::new();
                for id in windows {
                    let target = tab(view, id)?;
                    targets.extend(
                        target
                            .layers
                            .iter()
                            .flat_map(|layer| &layer.blocks)
                            .map(|block| (target.window_id.as_str(), block)),
                    );
                }
                return Ok(targets);
            }
            Self::CloseSession { session, .. } if *session == view.session_id => {
                return Ok(view
                    .windows
                    .iter()
                    .flat_map(|tab| {
                        tab.layers
                            .iter()
                            .flat_map(|l| &l.blocks)
                            .map(|b| (tab.window_id.as_str(), b))
                    })
                    .collect());
            }
            Self::CloseOtherTabs { window_id, .. } => (window_id, None),
            Self::CloseOtherPanes {
                window_id,
                block_id,
                ..
            } => (window_id, Some(block_id.as_str())),
            _ => return Err(stale().into()),
        };
        let source = tab(view, window)?;
        if kept_block.is_some_and(|kept| !pane_ids(source).any(|id| id == kept)) {
            return Err(stale().into());
        }
        let mut targets = Vec::new();
        for tab in &view.windows {
            if (tab.window_id == *window) != kept_block.is_some() {
                continue;
            }
            for block in tab.layers.iter().flat_map(|l| &l.blocks) {
                if Some(block.block_id.as_str()) != kept_block {
                    targets.push((tab.window_id.as_str(), block));
                }
            }
        }
        Ok(targets)
    }
}

fn stale() -> RequestRejected {
    RequestRejected::local("stale_target", "The selected pane or tab has changed")
}

fn tab<'a>(view: &'a SessionView, id: &str) -> Result<&'a WorkspaceWindow> {
    view.windows
        .iter()
        .find(|w| w.window_id == id)
        .ok_or_else(|| stale().into())
}

fn pane_ids(tab: &WorkspaceWindow) -> impl Iterator<Item = &str> {
    tab.layers
        .iter()
        .flat_map(|layer| &layer.blocks)
        .map(|b| b.block_id.as_str())
}

fn find_split<'a>(node: &'a LayoutNode, id: &str) -> Option<&'a super::LayoutSplit> {
    let split = node.split.as_deref()?;
    if split.split_id == id {
        Some(split)
    } else {
        find_split(&split.before, id).or_else(|| find_split(&split.after, id))
    }
}

/// Return the number of columns and rows needed for equal-sized panes, and a
/// representative leaf that can identify this subtree to session.resize_pane.
fn balanced_splits<'a>(
    node: &'a LayoutNode,
    resizes: &mut Vec<(&'a super::LayoutSplit, Value)>,
    preserved: Option<&HashSet<String>>,
) -> Option<([usize; 2], &'a str)> {
    if let Some(id) = &node.block_id {
        return Some(([1, 1], id));
    }
    let split = node.split.as_ref()?;
    let (left, before) = balanced_splits(&split.before, resizes, preserved)?;
    let (right, after) = balanced_splits(&split.after, resizes, preserved)?;
    let axis = match split.direction.as_str() {
        "horizontal" => 0,
        "vertical" => 1,
        _ => return None,
    };
    let mut span = [left[0].max(right[0]), left[1].max(right[1])];
    span[axis] = left[axis] + right[axis];
    let ratio = left[axis] as f32 / span[axis] as f32;
    if (split.ratio - ratio).abs() > f32::EPSILON
        && preserved.is_none_or(|ids| !ids.contains(&split.split_id))
    {
        resizes.push((split, json!({"direction":split.direction,"before_block_id":before,"after_block_id":after,"ratio":ratio})));
    }
    Some((span, before))
}

impl Workspace {
    pub(super) async fn layout_view(&mut self, session: &str) -> Result<SessionView> {
        let (_, value) = self
            .rpc("session.view", json!({"session_id":session}))
            .await?;
        serde_json::from_value(value).context("invalid Rex session view")
    }

    pub(super) async fn apply_layout(&mut self, action: LayoutAction) -> Result<()> {
        match action {
            LayoutAction::Tabs {
                session,
                windows,
                operation,
            } => {
                return self.operate_tabs(&session, &windows, operation).await;
            }
            LayoutAction::TransferPane {
                session,
                window_id,
                block_id,
                to_session,
                to_window,
                placement,
            } => {
                return self
                    .transfer_pane(
                        &session,
                        &window_id,
                        &block_id,
                        &to_session,
                        &to_window,
                        placement,
                    )
                    .await;
            }
            LayoutAction::Navigate {
                session,
                window,
                block,
            } => {
                return self
                    .navigate(&session, window.as_deref(), block.as_deref())
                    .await;
            }
            LayoutAction::RestoreNavigation {
                session,
                window,
                block,
                zoomed,
                tiled_zoomed,
            } => {
                return self
                    .restore_navigation(
                        &session,
                        &window,
                        &block,
                        zoomed.as_deref(),
                        tiled_zoomed.as_deref(),
                    )
                    .await;
            }
            LayoutAction::Onboarding => return self.open_onboarding().await,
            LayoutAction::ApplyShortcuts(overrides) => {
                let mut defaults = self.key_defaults.clone().ok_or_else(stale)?;
                defaults.overrides = overrides;
                return self.configure_keys(defaults).await;
            }
            LayoutAction::ApplyKeymapDefaults(layers) => {
                let mut defaults = self.key_defaults.clone().ok_or_else(stale)?;
                defaults.defaults = layers;
                return self.configure_keys(defaults).await;
            }
            _ => {}
        }
        let session = match &action {
            // Menu closes carry a confirmed set of blocks for the chosen session.
            LayoutAction::CloseSession {
                session,
                confirmed: Some(_),
            } => session.clone(),
            _ => self
                .state
                .view
                .as_ref()
                .ok_or_else(RequestRejected::no_selection)?
                .session_id
                .clone(),
        };
        let view = self.layout_view(&session).await?;
        match action {
            LayoutAction::RearrangePane {
                session: dragged_session,
                window,
                target_window,
                block,
                anchor,
                edge,
            } => {
                let contains = |window: &WorkspaceWindow, id: &str| {
                    window.zoomed_block_id.is_none()
                        && window
                            .layers
                            .iter()
                            .filter(|layer| layer.kind == "tiled")
                            .flat_map(|layer| &layer.blocks)
                            .any(|pane| pane.block_id == id)
                };
                if session != dragged_session
                    || block == anchor
                    || (edge.is_none() && window != target_window)
                    || !contains(tab(&view, &window)?, &block)
                    || !contains(tab(&view, &target_window)?, &anchor)
                {
                    return Err(stale().into());
                }
                match edge {
                    Some(edge) => {
                        let (direction, side) = edge.split_position();
                        self.rpc(
                            "session.move_block",
                            json!({
                                "session_id":session, "block_id":block, "anchor_block_id":anchor,
                                "direction":direction, "side":side
                            }),
                        )
                        .await?;
                    }
                    None => {
                        self.rpc(
                            "session.swap_blocks",
                            json!({
                                "session_id":session, "block_id":block, "other_block_id":anchor
                            }),
                        )
                        .await?;
                    }
                }
            }
            LayoutAction::EditTile {
                window,
                block,
                edit,
            } => {
                let root = tab(&view, &window)?
                    .layers
                    .iter()
                    .find(|l| l.kind == "tiled")
                    .and_then(|l| l.layout.as_ref())
                    .ok_or_else(stale)?;
                let (method, mut args) = edit.request(root, &block).ok_or_else(stale)?;
                args["session_id"] = json!(session);
                self.rpc(method, args).await?;
            }
            LayoutAction::Onboarding
            | LayoutAction::Tabs { .. }
            | LayoutAction::TransferPane { .. }
            | LayoutAction::Navigate { .. }
            | LayoutAction::RestoreNavigation { .. }
            | LayoutAction::ApplyShortcuts(_)
            | LayoutAction::ApplyKeymapDefaults(_) => unreachable!(),
            LayoutAction::SplitOnHost {
                block,
                host,
                direction,
            } => {
                let layout =
                    json!({"block":{"flavor":super::session_layout::SHELL_FLAVOR, "host":host}});
                let mut args = super::client::split_payload(&block, direction, layout);
                args["session_id"] = json!(session);
                self.rpc("session.new_split", args).await?;
            }
            LayoutAction::OnboardingStep { block, step } => {
                self.rpc(
                    "com.superlogical.onboarding.set_step",
                    json!({"session_id":session,"block_id":block,"args":{"step":step}}),
                )
                .await?;
            }
            LayoutAction::CloseSession {
                session: requested,
                ref confirmed,
            } => {
                if session != requested {
                    return Err(stale().into());
                }
                let actual: HashSet<_> = view
                    .windows
                    .iter()
                    .flat_map(pane_ids)
                    .map(str::to_owned)
                    .collect();
                if confirmed
                    .as_ref()
                    .is_some_and(|expected| expected != &actual)
                {
                    return Err(stale().into());
                }
                self.undoable_close("session.destroy", json!({"session_id":session}))
                    .await?;
                return self.reconcile(true, true).await;
            }
            LayoutAction::MoveTab {
                window_id,
                position,
            } => {
                let from = view
                    .windows
                    .iter()
                    .position(|w| w.window_id == window_id)
                    .ok_or_else(stale)?;
                let to = position.resolve(from, view.windows.len()).ok_or_else(|| {
                    RequestRejected::local("invalid_position", "No tab at that position")
                })?;
                if from != to {
                    let before = view
                        .windows
                        .iter()
                        .filter(|w| w.window_id != window_id)
                        .nth(to)
                        .map(|w| &w.window_id);
                    self.rpc("session.move_window", json!({"session_id":session,"window_id":window_id,"before_window_id":before})).await?;
                }
            }
            LayoutAction::MovePane {
                window_id,
                block_id,
                destination,
            } => {
                if !pane_ids(tab(&view, &window_id)?).any(|id| id == block_id) {
                    return Err(stale().into());
                }
                let new_tab = destination.is_none();
                let anchor = if let Some(id) = destination {
                    let target = tab(&view, &id)?;
                    if id == window_id {
                        return Err(RequestRejected::local(
                            "invalid_destination",
                            "Choose another tab",
                        )
                        .into());
                    }
                    target
                        .focused_block_id
                        .as_deref()
                        .or_else(|| pane_ids(target).next())
                        .ok_or_else(stale)?
                        .to_owned()
                } else {
                    let (_, created) = self.rpc("session.new_window", json!({"session_id":session,"focus":false,"layout":{"block":{"flavor":"com.superlogical.terminal.shell"}}})).await?;
                    created["block_ids"][0]
                        .as_str()
                        .context("Rex created the new tab without a pane")?
                        .to_owned()
                };
                let result = self
                    .rpc(
                        "session.move_block",
                        json!({"session_id":session,"block_id":block_id,"anchor_block_id":anchor}),
                    )
                    .await;
                // The server requires one freshly created block in a new window.
                // Remove only that block, including after a definitive move rejection.
                // A failed transport can have an unknown result; do not replay the move.
                if new_tab
                    && (result.is_ok() || result.as_ref().is_err_and(|e| e.rejection().is_some()))
                {
                    self.rpc(
                        "block.close",
                        json!({"session_id":session,"block_id":anchor}),
                    )
                    .await?;
                }
                result?;
            }
            ref action @ (LayoutAction::Balance { .. } | LayoutAction::AutoBalance { .. }) => {
                let (window_id, preserved, previous) = match action {
                    LayoutAction::Balance { window_id } => (window_id, None, None),
                    LayoutAction::AutoBalance {
                        window_id,
                        preserved,
                        previous_splits,
                    } => (window_id, Some(preserved), Some(previous_splits)),
                    _ => unreachable!(),
                };
                let mut resizes = Vec::new();
                for layer in &tab(&view, window_id)?.layers {
                    if let Some(root) = &layer.layout {
                        balanced_splits(root, &mut resizes, preserved);
                    }
                }
                for (split, mut args) in resizes {
                    args["session_id"] = json!(session);
                    self.rpc("session.resize_pane", args).await?;
                    if (split.ratio - 0.5).abs() > f32::EPSILON
                        && previous.is_some_and(|ids| !ids.contains(&split.split_id))
                    {
                        self.split_ratio_overridden = true;
                    }
                }
            }
            LayoutAction::CloseOtherTabs { ref confirmed, .. }
            | LayoutAction::CloseOtherPanes { ref confirmed, .. } => {
                let others = action.close_candidates(&view)?;
                if let Some(approved) = confirmed {
                    let seen: HashSet<_> = others.iter().map(|(_, b)| b.block_id.clone()).collect();
                    if &seen != approved {
                        return Err(stale().into());
                    }
                }
                let keep_last = matches!(action, LayoutAction::CloseOtherPanes { .. });
                // A new pane can arrive in a target tab between requests. Closing
                // each named block avoids implicitly closing that new arrival too.
                for (source, block) in others {
                    let current = self.layout_view(&session).await?;
                    let candidates = action.close_candidates(&current)?;
                    if candidates
                        .iter()
                        .any(|(tab, other)| *tab == source && other.block_id == block.block_id)
                    {
                        let args = json!({"session_id":session,"block_id":block.block_id,"keep_last":keep_last});
                        self.undoable_close("block.close", args).await?;
                    }
                }
            }
            LayoutAction::TransposeSplit {
                window_id,
                layer_id,
                split_id,
                after_arm,
                ratio,
            } => {
                if !(ratio.is_finite() && (0.01..=0.99).contains(&ratio)) {
                    return Err(stale().into());
                }
                let root = tab(&view, &window_id)?
                    .layers
                    .iter()
                    .find(|l| l.layer_id == layer_id && l.state.as_deref() != Some("minimized"))
                    .and_then(|l| l.layout.as_ref())
                    .ok_or_else(stale)?;
                let parent = find_split(root, &split_id).ok_or_else(stale)?;
                let first = parent.before.split.as_deref().ok_or_else(stale)?;
                let second = parent.after.split.as_deref().ok_or_else(stale)?;
                if first.direction == parent.direction
                    || second.direction != first.direction
                    || (first.ratio - second.ratio).abs() > 0.01
                {
                    return Err(stale().into());
                }
                let q00 = first
                    .before
                    .block_id
                    .as_deref()
                    .ok_or_else(stale)?
                    .to_owned();
                let q01 = first
                    .after
                    .block_id
                    .as_deref()
                    .ok_or_else(stale)?
                    .to_owned();
                let q10 = second
                    .before
                    .block_id
                    .as_deref()
                    .ok_or_else(stale)?
                    .to_owned();
                let q11 = second
                    .after
                    .block_id
                    .as_deref()
                    .ok_or_else(stale)?
                    .to_owned();
                let direction = parent.direction.clone();
                let before_ratio = if after_arm { parent.ratio } else { ratio };
                let after_ratio = if after_arm { ratio } else { parent.ratio };
                self.rpc(
                    "session.move_block",
                    json!({
                        "session_id": session,
                        "block_id": q10,
                        "anchor_block_id": q00,
                        "direction": direction,
                        "side": "after",
                        "ratio": before_ratio,
                    }),
                )
                .await?;
                self.rpc(
                    "session.move_block",
                    json!({
                        "session_id": session,
                        "block_id": q11,
                        "anchor_block_id": q01,
                        "direction": direction,
                        "side": "after",
                        "ratio": after_ratio,
                    }),
                )
                .await?;
            }
        }
        self.reconcile(false, true).await
    }
}
