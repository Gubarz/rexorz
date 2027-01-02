//! Translate a dragged divider into the owning server split's ratio.
use super::*;
use gpui::{DispatchPhase, MouseMoveEvent, MouseUpEvent};
use rex_api::workspace::{LayoutAction, LayoutSplit};
use std::time::{Duration, Instant};

/// Magnetic snap radius in screen pixels when dragging near center (50%) or a
/// parallel divider in the same layer. Hold Alt while dragging to bypass.
const SNAP_THRESHOLD_PX: f32 = 7.0;

/// Maximum difference in normalized ratio for two opposite child splits of a
/// 2×2 leaf grid to count as an aligned crosshair that can transpose on drag.
const ALIGN_EPS: f32 = 0.002;

#[derive(Clone, Copy, Debug, PartialEq)]
struct TransposeArm {
    after_arm: bool,
    cross_ratio: f32,
}

#[derive(Clone)]
struct Divider {
    split_id: String,
    horizontal: bool,
    rect: [f32; 4],
    parent_rect: [f32; 4],
    ratio: f32,
    transpose: Option<TransposeArm>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct SnapTarget {
    ratio: f32,
    cross_start: f32,
    cross_end: f32,
    is_center: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ActiveSnap {
    horizontal: bool,
    axis_pos: f32,
    cross_start: f32,
    cross_end: f32,
}

struct Projection {
    window_id: String,
    layer_id: String,
    split_id: String,
    transpose: Option<TransposeArm>,
    ratio: f32,
}

struct Drag {
    projection: Projection,
    initial: f32,
    horizontal: bool,
    rect: [f32; 4],
    origin: Point<Pixels>,
    snap_targets: Vec<SnapTarget>,
    snapped: Option<ActiveSnap>,
    last_sent: Option<(Instant, f32)>,
    in_flight: Option<u64>,
}

#[derive(Default)]
pub(super) struct State {
    active: Option<Drag>,
    // Keep releases in order so overlapping parent and child edits compose.
    pending: Vec<(u64, Projection)>,
}

impl State {
    pub(super) fn dragging(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn settle(&mut self, request: u64) {
        if let Some(drag) = &mut self.active
            && drag.in_flight == Some(request)
        {
            drag.in_flight = None;
        }
        self.pending.retain(|(id, _)| *id != request);
    }

    fn sent_resize(&mut self, drag: &mut Drag) {
        let edit = &drag.projection;
        // The worker can coalesce a prior release into the gesture's first write.
        if drag.last_sent.is_none() {
            self.pending.retain(|(_, previous)| {
                previous.window_id != edit.window_id || previous.split_id != edit.split_id
            });
        }
        drag.last_sent = Some((Instant::now(), edit.ratio));
    }

    fn record(&mut self, drag: Drag, done: bool) {
        if !done {
            self.active = Some(drag);
        } else if let Some(request) = drag.in_flight {
            self.pending.push((request, drag.projection));
        }
    }

    pub(super) fn project(
        &mut self,
        windows: &[WorkspaceWindow],
        current: Option<&WorkspaceWindow>,
        preview: &mut Option<WorkspaceWindow>,
    ) {
        self.pending
            .retain(|(_, edit)| windows.iter().any(|tab| edit.target(tab).is_some()));
        let _ = self.active.take_if(|drag| {
            current
                .and_then(|tab| drag.projection.target(tab))
                .is_none()
        });
        let Some(tab) = current else { return };
        let released = self.pending.iter().map(|(_, edit)| edit);
        for edit in released.chain(self.active.iter().map(|drag| &drag.projection)) {
            if edit.window_id == tab.window_id {
                edit.apply(preview.get_or_insert_with(|| tab.clone()));
            }
        }
    }
}

/// Layout nodes use absolute, normalized window coordinates, even in floating layers.
pub(super) fn reflow(node: &mut LayoutNode, rect: [f32; 4]) {
    node.rect = rect;
    if let Some(split) = &mut node.split {
        let axis = usize::from(split.direction == "vertical");
        let size = axis + 2;
        let mut before = rect;
        before[size] *= split.ratio;
        let mut after = rect;
        after[axis] += before[size];
        after[size] -= before[size];
        reflow(&mut split.before, before);
        reflow(&mut split.after, after);
    }
}

fn apply_ratio(node: &mut LayoutNode, id: &str, ratio: f32) -> bool {
    let Some(split) = &mut node.split else {
        return false;
    };
    if split.split_id == id {
        if split.ratio != ratio {
            split.ratio = ratio;
            reflow(node, node.rect);
        }
        true
    } else {
        apply_ratio(&mut split.before, id, ratio) || apply_ratio(&mut split.after, id, ratio)
    }
}

/// Check whether `node` is an aligned 2×2 leaf crosshair whose parent seam can
/// be dragged independently on either side by transposing row-major ↔ col-major.
fn aligned_crosshair(node: &LayoutNode) -> Option<f32> {
    let parent = node.split.as_deref()?;
    let first = parent.before.split.as_deref()?;
    let second = parent.after.split.as_deref()?;
    if first.direction == parent.direction || second.direction != first.direction {
        return None;
    }
    if first.before.block_id.is_none()
        || first.after.block_id.is_none()
        || second.before.block_id.is_none()
        || second.after.block_id.is_none()
    {
        return None;
    }
    ((first.ratio - second.ratio).abs() <= ALIGN_EPS).then_some(first.ratio)
}

/// Locally transpose an aligned 2×2 split node in-place for smooth 60 fps drag
/// preview before committing the two server `session.move_block` RPCs on drop.
fn apply_transpose(node: &mut LayoutNode, id: &str, arm: TransposeArm, ratio: f32) -> bool {
    let Some(split) = &mut node.split else {
        return false;
    };
    if split.split_id != id {
        return apply_transpose(&mut split.before, id, arm, ratio)
            || apply_transpose(&mut split.after, id, arm, ratio);
    }
    if (ratio - split.ratio).abs() <= f32::EPSILON || aligned_crosshair(node).is_none() {
        return true;
    }
    let rect = node.rect;
    let Some(outer) = node.split.take() else {
        return false;
    };
    let parent_dir = outer.direction;
    let new_parent_dir = if parent_dir == "vertical" {
        "horizontal".to_owned()
    } else {
        "vertical".to_owned()
    };
    let parent_ratio = outer.ratio;
    let Some(first) = outer.before.split else {
        return false;
    };
    let Some(second) = outer.after.split else {
        return false;
    };
    let before_ratio = if arm.after_arm { parent_ratio } else { ratio };
    let after_ratio = if arm.after_arm { ratio } else { parent_ratio };
    let new_before = LayoutNode {
        block_id: None,
        rect,
        split: Some(Box::new(LayoutSplit {
            split_id: first.split_id,
            direction: parent_dir.clone(),
            ratio: before_ratio,
            before: first.before,
            after: second.before,
        })),
    };
    let new_after = LayoutNode {
        block_id: None,
        rect,
        split: Some(Box::new(LayoutSplit {
            split_id: second.split_id,
            direction: parent_dir,
            ratio: after_ratio,
            before: first.after,
            after: second.after,
        })),
    };
    node.split = Some(Box::new(LayoutSplit {
        split_id: outer.split_id,
        direction: new_parent_dir,
        ratio: first.ratio,
        before: new_before,
        after: new_after,
    }));
    reflow(node, rect);
    true
}

/// Collect snap ratios for a divider being dragged: its own 50% center, the
/// opposite arm if transposing a 2×2 crosshair, plus any stationary parallel
/// dividers elsewhere in the same layer (excluding its own subtree).
fn collect_snap_targets(layout: Option<&LayoutNode>, target: &Divider) -> Vec<SnapTarget> {
    let axis = usize::from(!target.horizontal);
    let cross = 1 - axis;
    let span = target.rect[axis + 2];
    let min_ratio = target.ratio.min(0.03);
    let max_ratio = target.ratio.max(0.97);
    let mut out = vec![SnapTarget {
        ratio: 0.5,
        cross_start: target.rect[cross],
        cross_end: target.rect[cross] + target.rect[cross + 2],
        is_center: true,
    }];
    if let Some(arm) = target.transpose {
        // Snap cleanly back onto the stationary sibling half of the crosshair.
        let full_start = target.parent_rect[cross];
        let full_span = target.parent_rect[cross + 2];
        let mid = full_start + full_span * arm.cross_ratio;
        let (opp_start, opp_end) = if arm.after_arm {
            (full_start, mid)
        } else {
            (mid, full_start + full_span)
        };
        out.push(SnapTarget {
            ratio: target.ratio,
            cross_start: opp_start,
            cross_end: opp_end,
            is_center: false,
        });
    }
    let Some(root) = layout else {
        return out;
    };
    if span <= f32::EPSILON {
        return out;
    }

    fn walk(
        node: &LayoutNode,
        target: &Divider,
        axis: usize,
        cross: usize,
        min_ratio: f32,
        max_ratio: f32,
        out: &mut Vec<SnapTarget>,
    ) {
        let Some(split) = &node.split else { return };
        if split.split_id == target.split_id {
            // Descendants move with this split, so they cannot be stationary alignment targets.
            return;
        }
        let horizontal = split.direction != "vertical";
        if horizontal == target.horizontal
            && first_leaf(&split.before).is_some()
            && first_leaf(&split.after).is_some()
        {
            let pos = node.rect[axis] + node.rect[axis + 2] * split.ratio;
            let ratio = (pos - target.rect[axis]) / target.rect[axis + 2];
            if ratio.is_finite() && (min_ratio..=max_ratio).contains(&ratio) {
                out.push(SnapTarget {
                    ratio,
                    cross_start: node.rect[cross],
                    cross_end: node.rect[cross] + node.rect[cross + 2],
                    is_center: false,
                });
            }
        }
        walk(
            &split.before,
            target,
            axis,
            cross,
            min_ratio,
            max_ratio,
            out,
        );
        walk(&split.after, target, axis, cross, min_ratio, max_ratio, out);
    }

    walk(root, target, axis, cross, min_ratio, max_ratio, &mut out);
    out
}

impl Projection {
    fn target<'a>(&self, tab: &'a WorkspaceWindow) -> Option<&'a rex_api::workspace::LayoutSplit> {
        fn find<'a>(node: &'a LayoutNode, id: &str) -> Option<&'a rex_api::workspace::LayoutSplit> {
            let split = node.split.as_deref()?;
            if split.split_id == id {
                Some(split)
            } else {
                find(&split.before, id).or_else(|| find(&split.after, id))
            }
        }
        if self.window_id != tab.window_id || tab.zoomed_block_id.is_some() {
            return None;
        }
        let layer = tab.layers.iter().find(|layer| {
            layer.layer_id == self.layer_id && layer.state.as_deref() != Some("minimized")
        })?;
        find(layer.layout.as_ref()?, &self.split_id)
    }

    fn apply(&self, tab: &mut WorkspaceWindow) {
        if let Some(root) = tab
            .layers
            .iter_mut()
            .find(|layer| layer.layer_id == self.layer_id)
            .and_then(|layer| layer.layout.as_mut())
        {
            if let Some(arm) = self.transpose {
                apply_transpose(root, &self.split_id, arm, self.ratio);
            } else {
                apply_ratio(root, &self.split_id, self.ratio);
            }
        }
    }
}

impl Drag {
    fn new(
        divider: Divider,
        window_id: String,
        layer_id: String,
        origin: Point<Pixels>,
        snap_targets: Vec<SnapTarget>,
    ) -> Self {
        Self {
            projection: Projection {
                window_id,
                layer_id,
                split_id: divider.split_id,
                transpose: divider.transpose,
                ratio: divider.ratio,
            },
            initial: divider.ratio,
            horizontal: divider.horizontal,
            rect: divider.rect,
            origin,
            snap_targets,
            snapped: None,
            last_sent: None,
            in_flight: None,
        }
    }

    fn pointer_ratio(&self, location: Point<Pixels>, bounds: Bounds<Pixels>) -> Option<f32> {
        let [_, _, width, height] = self.rect;
        // Preserve where the pointer grabbed the seven-pixel divider hit area.
        let delta = if self.horizontal {
            (location.x - self.origin.x) / (bounds.size.width * width)
        } else {
            (location.y - self.origin.y) / (bounds.size.height * height)
        };
        let initial = self.initial;
        delta
            .is_finite()
            .then(|| (initial + delta).clamp(initial.min(0.03), initial.max(0.97)))
    }

    fn snapped_ratio(
        &self,
        raw_ratio: f32,
        bounds: Bounds<Pixels>,
        disable_snap: bool,
    ) -> (f32, Option<ActiveSnap>) {
        if disable_snap {
            return (raw_ratio, None);
        }
        let axis = usize::from(!self.horizontal);
        let cross = 1 - axis;
        let span_px = if self.horizontal {
            f32::from(bounds.size.width) * self.rect[2]
        } else {
            f32::from(bounds.size.height) * self.rect[3]
        };
        if !span_px.is_finite() || span_px <= 1.0 {
            return (raw_ratio, None);
        }

        let mut best: Option<(f32, SnapTarget)> = None;
        for &target in &self.snap_targets {
            let dist_px = ((raw_ratio - target.ratio) * span_px).abs();
            if dist_px > SNAP_THRESHOLD_PX {
                continue;
            }
            let replace = match best {
                None => true,
                Some((best_dist, best_target)) => {
                    if (dist_px - best_dist).abs() <= 0.5 {
                        target.is_center && !best_target.is_center
                    } else {
                        dist_px < best_dist
                    }
                }
            };
            if replace {
                best = Some((dist_px, target));
            }
        }

        let Some((_, chosen)) = best else {
            return (raw_ratio, None);
        };
        let mut cross_start = self.rect[cross];
        let mut cross_end = cross_start + self.rect[cross + 2];
        for &target in &self.snap_targets {
            if ((target.ratio - chosen.ratio) * span_px).abs() <= 1.0 {
                cross_start = cross_start.min(target.cross_start);
                cross_end = cross_end.max(target.cross_end);
            }
        }
        let axis_pos = self.rect[axis] + self.rect[axis + 2] * chosen.ratio;
        (
            chosen.ratio,
            Some(ActiveSnap {
                horizontal: self.horizontal,
                axis_pos,
                cross_start,
                cross_end,
            }),
        )
    }
}

fn first_leaf(node: &LayoutNode) -> Option<&str> {
    if let Some(id) = &node.block_id {
        return Some(id);
    }
    first_leaf(&node.split.as_ref()?.before)
}

fn dividers(node: &LayoutNode, out: &mut Vec<Divider>) {
    let Some(split) = &node.split else { return };
    if first_leaf(&split.before).is_some() && first_leaf(&split.after).is_some() {
        let horizontal = split.direction != "vertical";
        if let Some(cross_ratio) = aligned_crosshair(node) {
            // Split the parent seam into two independent arm handles so either half
            // of an aligned 2×2 square can be dragged on its own (hold Shift to move
            // both halves together).
            let axis = usize::from(!horizontal);
            let cross = 1 - axis;
            let mut before_rect = node.rect;
            before_rect[cross + 2] *= cross_ratio;
            let mut after_rect = node.rect;
            after_rect[cross] += before_rect[cross + 2];
            after_rect[cross + 2] -= before_rect[cross + 2];
            for (after_arm, arm_rect) in [(false, before_rect), (true, after_rect)] {
                out.push(Divider {
                    split_id: split.split_id.clone(),
                    horizontal,
                    rect: arm_rect,
                    parent_rect: node.rect,
                    ratio: split.ratio,
                    transpose: Some(TransposeArm {
                        after_arm,
                        cross_ratio,
                    }),
                });
            }
        } else {
            out.push(Divider {
                split_id: split.split_id.clone(),
                horizontal,
                rect: node.rect,
                parent_rect: node.rect,
                ratio: split.ratio,
                transpose: None,
            });
        }
    }
    dividers(&split.before, out);
    dividers(&split.after, out);
}

impl WorkspaceUi {
    pub(super) fn dividers(
        &self,
        layer: &rex_api::workspace::WorkspaceLayer,
        cx: &mut Context<Self>,
    ) -> Vec<gpui::AnyElement> {
        let Some(tab) = self.tab() else { return vec![] };
        if self.connection.identity.read_only
            || tab.zoomed_block_id.is_some()
            || layer.kind == "tiled" && tab.tiled_zoomed_block_id.is_some()
        {
            return vec![];
        }
        let mut result = Vec::new();
        if let Some(layout) = &layer.layout {
            dividers(layout, &mut result);
        }
        result
            .into_iter()
            .enumerate()
            .map(|(i, d)| {
                let [x, y, width, height] = d.rect;
                let tab = tab.window_id.clone();
                let layer_id = layer.layer_id.clone();
                let arm_targets = collect_snap_targets(layer.layout.as_ref(), &d);
                let full_targets = d.transpose.map(|_| {
                    let mut full = d.clone();
                    full.transpose = None;
                    full.rect = full.parent_rect;
                    collect_snap_targets(layer.layout.as_ref(), &full)
                });
                div()
                    .id((gpui::SharedString::from(layer_id.clone()), i))
                    .absolute()
                    .when(d.horizontal, |s| {
                        s.left(relative(x + width * d.ratio))
                            .ml(px(-3.5))
                            .top(relative(y))
                            .w(px(7.))
                            .h(relative(height))
                            .cursor_ew_resize()
                    })
                    .when(!d.horizontal, |s| {
                        s.top(relative(y + height * d.ratio))
                            .mt(px(-3.5))
                            .left(relative(x))
                            .h(px(7.))
                            .w(relative(width))
                            .cursor_ns_resize()
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |ui, event: &gpui::MouseDownEvent, _, cx| {
                            if event.click_count >= 2 {
                                let mut full = d.clone();
                                full.transpose = None;
                                full.rect = full.parent_rect;
                                ui.center_divider(full, tab.clone(), layer_id.clone(), cx);
                                cx.stop_propagation();
                                return;
                            }
                            let (divider, snap_targets) =
                                if event.modifiers.shift && d.transpose.is_some() {
                                    let mut full = d.clone();
                                    full.transpose = None;
                                    full.rect = full.parent_rect;
                                    (full, full_targets.clone().unwrap_or_default())
                                } else {
                                    (d.clone(), arm_targets.clone())
                                };
                            ui.divider.active = Some(Drag::new(
                                divider,
                                tab.clone(),
                                layer_id.clone(),
                                event.position,
                                snap_targets,
                            ));
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            })
            .collect()
    }

    pub(super) fn divider_snap_guide(&self, c: Chrome) -> gpui::AnyElement {
        let Some(snap) = self.divider.active.as_ref().and_then(|drag| drag.snapped) else {
            return div().into_any_element();
        };
        let color = gpui::rgba((c.accent << 8) | 0xc8);
        let span = (snap.cross_end - snap.cross_start).max(0.0);
        div()
            .absolute()
            .when(snap.horizontal, |line| {
                line.left(relative(snap.axis_pos))
                    .ml(px(-1.))
                    .top(relative(snap.cross_start))
                    .w(px(2.))
                    .h(relative(span))
            })
            .when(!snap.horizontal, |line| {
                line.top(relative(snap.axis_pos))
                    .mt(px(-1.))
                    .left(relative(snap.cross_start))
                    .h(px(2.))
                    .w(relative(span))
            })
            .bg(color)
            .into_any_element()
    }

    pub(super) fn track_divider(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let view = cx.entity();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let moved = view.clone();
                window.on_mouse_event(
                    move |event: &MouseMoveEvent, phase: DispatchPhase, window, cx| {
                        if phase.capture() && moved.read(cx).divider.dragging() {
                            moved.update(cx, |ui, cx| {
                                ui.resize_divider(
                                    event.position,
                                    bounds,
                                    event.modifiers.alt,
                                    event.pressed_button != Some(MouseButton::Left),
                                    cx,
                                );
                                ui.present_drag(window, cx);
                            });
                            cx.stop_propagation();
                        }
                    },
                );
                window.on_mouse_event(move |event: &MouseUpEvent, phase: DispatchPhase, _, cx| {
                    if phase.capture()
                        && event.button == MouseButton::Left
                        && view.read(cx).divider.dragging()
                    {
                        view.update(cx, |ui, cx| {
                            ui.resize_divider(event.position, bounds, event.modifiers.alt, true, cx)
                        });
                        cx.stop_propagation();
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn center_divider(
        &mut self,
        divider: Divider,
        window_id: String,
        layer_id: String,
        cx: &mut Context<Self>,
    ) {
        self.divider.active = Some(Drag::new(
            divider,
            window_id,
            layer_id,
            gpui::point(px(0.), px(0.)),
            Vec::new(),
        ));
        self.update_divider(0.5, None, true, cx);
    }

    fn resize_divider(
        &mut self,
        location: Point<Pixels>,
        bounds: Bounds<Pixels>,
        disable_snap: bool,
        done: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(drag) = &self.divider.active {
            let (ratio, snapped) = match drag.pointer_ratio(location, bounds) {
                Some(raw) => drag.snapped_ratio(raw, bounds, disable_snap),
                None => (drag.projection.ratio, drag.snapped),
            };
            self.update_divider(ratio, if done { None } else { snapped }, done, cx);
        }
    }

    pub(super) fn finish_divider(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = &self.divider.active {
            self.update_divider(drag.projection.ratio, None, true, cx);
        }
    }

    fn update_divider(
        &mut self,
        ratio: f32,
        snapped: Option<ActiveSnap>,
        done: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(mut drag) = self.divider.active.take() else {
            return;
        };
        let Some(split) = self.tab().and_then(|tab| drag.projection.target(tab)) else {
            cx.notify();
            return;
        };
        let changed = drag.projection.ratio != ratio || drag.snapped != snapped;
        drag.projection.ratio = ratio;
        drag.snapped = snapped;
        let edit = &drag.projection;
        if let Some(arm) = edit.transpose {
            // Preview the transposed 2×2 split locally during the drag, then commit
            // the two `session.move_block` RPCs atomically on release.
            if done && (ratio - drag.initial).abs() > f32::EPSILON {
                drag.in_flight = self.send_drag_geometry(
                    WorkspaceAction::Layout(LayoutAction::TransposeSplit {
                        window_id: edit.window_id.clone(),
                        layer_id: edit.layer_id.clone(),
                        split_id: edit.split_id.clone(),
                        after_arm: arm.after_arm,
                        ratio,
                    }),
                    cx,
                );
            }
        } else {
            let (unsent, due) = match drag.last_sent {
                Some((at, last)) => (last != ratio, at.elapsed() >= Duration::from_millis(45)),
                None => (ratio != drag.initial, true),
            };
            if unsent
                && (done || (due && drag.in_flight.is_none()))
                && let (Some(before), Some(after)) =
                    (first_leaf(&split.before), first_leaf(&split.after))
            {
                drag.in_flight = self.send_drag_geometry(
                    WorkspaceAction::ResizeSplit {
                        before: before.to_owned(),
                        after: after.to_owned(),
                        direction: if drag.horizontal {
                            Direction::Right
                        } else {
                            Direction::Down
                        },
                        ratio,
                    },
                    cx,
                );
                if drag.in_flight.is_some() {
                    self.connection
                        .pane_registry
                        .manual_splits
                        .insert(edit.split_id.clone());
                    self.divider.sent_resize(&mut drag);
                }
            }
        }
        self.divider.record(drag, done);
        if changed || done {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActiveSnap, Divider, Drag, State, apply_ratio, apply_transpose, collect_snap_targets,
        dividers,
    };
    use gpui::{Bounds, point, px, size};
    use rex_api::workspace::{LayoutNode, WorkspaceWindow};
    use serde_json::json;

    fn window(id: &str) -> WorkspaceWindow {
        serde_json::from_value(json!({
            "window_id": id, "layers": [{
                "layer_id": "tiles", "kind": "tiled", "blocks": [],
                "bounds": [0,0,1,1], "layout": {"rect": [0,0,1,1], "split": {
                    "split_id": "split", "direction": "horizontal", "ratio": 0.5,
                    "before": {"block_id": "a", "rect": [0,0,0.5,1]},
                    "after": {"block_id": "b", "rect": [0.5,0,0.5,1]}
                }}
            }]
        }))
        .unwrap()
    }

    fn drag(ratio: f32, request: Option<u64>) -> Drag {
        let mut divider = Vec::new();
        dividers(
            window("one").layers[0].layout.as_ref().unwrap(),
            &mut divider,
        );
        let mut drag = Drag::new(
            divider.pop().unwrap(),
            "one".into(),
            "tiles".into(),
            point(px(0.), px(0.)),
            Vec::new(),
        );
        drag.projection.ratio = ratio;
        drag.in_flight = request;
        drag
    }

    #[test]
    fn active_split_wins_until_the_release_settles() {
        let tabs = [window("one"), window("two")];
        let mut state = State::default();
        state.record(drag(0.25, Some(1)), true);
        let mut preview = None;
        state.project(&tabs, Some(&tabs[1]), &mut preview);
        assert!(preview.is_none());
        assert_eq!(state.pending.len(), 1);

        state.record(drag(0.75, None), false);
        state.project(&tabs, Some(&tabs[0]), &mut preview);
        let tab = preview.take().unwrap();
        let split = tab.layers[0]
            .layout
            .as_ref()
            .unwrap()
            .split
            .as_ref()
            .unwrap();
        assert_eq!(split.before.rect, [0., 0., 0.75, 1.]);
        assert_eq!(tabs[0], window("one"));

        let mut next = state.active.take().unwrap();
        next.in_flight = Some(2);
        state.sent_resize(&mut next);
        state.record(next, true);
        assert_eq!(state.pending.len(), 1);
        state.settle(1);
        state.project(&tabs, Some(&tabs[0]), &mut preview);
        assert_eq!(preview.take(), Some(tab));
        state.settle(2);
        state.project(&tabs, Some(&tabs[0]), &mut preview);
        assert!(preview.is_none());
    }

    #[test]
    fn removed_split_cancels_active_and_pending_edits() {
        let mut tabs = [window("one")];
        tabs[0].layers[0].layout = None;
        let mut state = State::default();
        state.record(drag(0.25, Some(1)), true);
        state.record(drag(0.75, None), false);
        let mut preview = None;
        state.project(&tabs, Some(&tabs[0]), &mut preview);
        assert!(preview.is_none());
        assert!(!state.dragging());
        assert!(state.pending.is_empty());
    }

    #[test]
    fn settling_an_active_split_keeps_another_splits_release() {
        let mut state = State::default();
        state.record(drag(0.25, Some(1)), true);
        let mut next = drag(0.75, Some(2));
        next.projection.split_id = "other".into();
        state.sent_resize(&mut next);
        state.record(next, false);

        state.settle(0);
        assert_eq!(state.active.as_ref().unwrap().in_flight, Some(2));
        state.settle(2);
        let settled = state.active.take().unwrap();
        assert_eq!(settled.in_flight, None);
        state.record(settled, true);
        assert_eq!(state.pending.len(), 1);
        assert_eq!(state.pending[0].1.split_id, "split");
        state.settle(1);
        assert!(state.pending.is_empty());
    }

    #[test]
    fn nested_split_preview_reflows_only_its_subtree_inside_a_floating_layer() {
        let mut root: LayoutNode = serde_json::from_value(json!({
            "rect": [0.125, 0.25, 0.5, 0.5],
            "split": {
                "split_id": "outer", "direction": "horizontal", "ratio": 0.5,
                "before": {"block_id": "left", "rect": [0.125, 0.25, 0.25, 0.5]},
                "after": {"rect": [0.375, 0.25, 0.25, 0.5], "split": {
                    "split_id": "inner", "direction": "vertical", "ratio": 0.5,
                    "before": {"block_id": "top", "rect": [0.375, 0.25, 0.25, 0.25]},
                    "after": {"block_id": "bottom", "rect": [0.375, 0.5, 0.25, 0.25]}
                }}
            }
        }))
        .unwrap();
        assert!(apply_ratio(&mut root, "inner", 0.75));
        let outer = root.split.as_ref().unwrap();
        assert_eq!(outer.before.rect, [0.125, 0.25, 0.25, 0.5]);
        assert_eq!(outer.after.rect, [0.375, 0.25, 0.25, 0.5]);
        let inner = outer.after.split.as_ref().unwrap();
        assert_eq!(inner.before.rect, [0.375, 0.25, 0.25, 0.375]);
        assert_eq!(inner.after.rect, [0.375, 0.625, 0.25, 0.125]);

        // An overlapping parent edit preserves the child's independently dragged ratio.
        assert!(apply_ratio(&mut root, "outer", 0.25));
        let inner = root.split.as_ref().unwrap().after.split.as_ref().unwrap();
        assert_eq!(inner.before.rect, [0.25, 0.25, 0.375, 0.375]);
        assert_eq!(inner.after.rect, [0.25, 0.625, 0.375, 0.125]);
    }

    #[test]
    fn pointer_delta_preserves_grab_offset_and_scales_to_nested_split() {
        let drag = Drag::new(
            Divider {
                split_id: "split".into(),
                horizontal: true,
                rect: [0.25, 0.25, 0.5, 0.75],
                parent_rect: [0.25, 0.25, 0.5, 0.75],
                ratio: 0.5,
                transpose: None,
            },
            "tab".into(),
            "layer".into(),
            point(px(603.), px(170.)),
            Vec::new(),
        );
        let bounds = Bounds::new(point(px(100.), px(40.)), size(px(1000.), px(700.)));
        assert_eq!(drag.pointer_ratio(drag.origin, bounds), Some(0.5));
        assert_eq!(
            drag.pointer_ratio(point(px(728.), px(90.)), bounds),
            Some(0.75)
        );
        assert_eq!(
            drag.pointer_ratio(point(px(1200.), px(90.)), bounds),
            Some(0.97)
        );
    }

    #[test]
    fn four_pane_square_snaps_to_center_and_aligned_sibling_divider() {
        // 2×2 grid: vertical center divider, left column split at 0.35, right column split at 0.62.
        let layout: LayoutNode = serde_json::from_value(json!({
            "rect": [0.0, 0.0, 1.0, 1.0],
            "split": {
                "split_id": "root", "direction": "horizontal", "ratio": 0.5,
                "before": {
                    "rect": [0.0, 0.0, 0.5, 1.0],
                    "split": {
                        "split_id": "left", "direction": "vertical", "ratio": 0.35,
                        "before": {"block_id": "a", "rect": [0.0, 0.0, 0.5, 0.35]},
                        "after": {"block_id": "c", "rect": [0.0, 0.35, 0.5, 0.65]}
                    }
                },
                "after": {
                    "rect": [0.5, 0.0, 0.5, 1.0],
                    "split": {
                        "split_id": "right", "direction": "vertical", "ratio": 0.62,
                        "before": {"block_id": "b", "rect": [0.5, 0.0, 0.5, 0.62]},
                        "after": {"block_id": "d", "rect": [0.5, 0.62, 0.5, 0.38]}
                    }
                }
            }
        }))
        .unwrap();

        let right = Divider {
            split_id: "right".into(),
            horizontal: false,
            rect: [0.5, 0.0, 0.5, 1.0],
            parent_rect: [0.5, 0.0, 0.5, 1.0],
            ratio: 0.62,
            transpose: None,
        };
        let targets = collect_snap_targets(Some(&layout), &right);
        let drag = Drag::new(
            right,
            "tab".into(),
            "tiled".into(),
            point(px(750.), px(620.)),
            targets,
        );
        let bounds = Bounds::new(point(px(0.), px(0.)), size(px(1000.), px(1000.)));

        // Within 7 px of 50% center -> snaps to exact 0.5, highlighting right half only.
        let (r_center, snap_center) = drag.snapped_ratio(0.505, bounds, false);
        assert_eq!(r_center, 0.5);
        assert_eq!(
            snap_center,
            Some(ActiveSnap {
                horizontal: false,
                axis_pos: 0.5,
                cross_start: 0.5,
                cross_end: 1.0,
            })
        );

        // Within 7 px of left sibling divider (0.35) -> snaps to 0.35 with full-width alignment guide.
        let (r_align, snap_align) = drag.snapped_ratio(0.354, bounds, false);
        assert_eq!(r_align, 0.35);
        assert_eq!(
            snap_align,
            Some(ActiveSnap {
                horizontal: false,
                axis_pos: 0.35,
                cross_start: 0.0,
                cross_end: 1.0,
            })
        );

        // Beyond 7 px -> free movement with no snap.
        let (r_free, snap_free) = drag.snapped_ratio(0.42, bounds, false);
        assert_eq!(r_free, 0.42);
        assert_eq!(snap_free, None);

        // Alt bypasses snapping even directly inside the snap zone.
        let (r_alt, snap_alt) = drag.snapped_ratio(0.503, bounds, true);
        assert_eq!(r_alt, 0.503);
        assert_eq!(snap_alt, None);
    }

    #[test]
    fn aligned_two_by_two_crosshair_splits_parent_seam_and_transposes_preview() {
        // Row-major aligned 2×2: Top=(A|B @ 0.5), Bottom=(C|D @ 0.5), Root=(Top/Bottom @ 0.5).
        let mut layout: LayoutNode = serde_json::from_value(json!({
            "rect": [0.0, 0.0, 1.0, 1.0],
            "split": {
                "split_id": "root", "direction": "vertical", "ratio": 0.5,
                "before": {
                    "rect": [0.0, 0.0, 1.0, 0.5],
                    "split": {
                        "split_id": "top", "direction": "horizontal", "ratio": 0.5,
                        "before": {"block_id": "a", "rect": [0.0, 0.0, 0.5, 0.5]},
                        "after": {"block_id": "b", "rect": [0.5, 0.0, 0.5, 0.5]}
                    }
                },
                "after": {
                    "rect": [0.0, 0.5, 1.0, 0.5],
                    "split": {
                        "split_id": "bottom", "direction": "horizontal", "ratio": 0.5,
                        "before": {"block_id": "c", "rect": [0.0, 0.5, 0.5, 0.5]},
                        "after": {"block_id": "d", "rect": [0.5, 0.5, 0.5, 0.5]}
                    }
                }
            }
        }))
        .unwrap();

        let mut list = Vec::new();
        dividers(&layout, &mut list);
        // Expect 4 independent arms: left horizontal, right horizontal, top vertical, bottom vertical.
        assert_eq!(list.len(), 4);
        let right_arm = list
            .iter()
            .find(|d| d.split_id == "root" && d.transpose.is_some_and(|t| t.after_arm))
            .unwrap();
        assert_eq!(right_arm.rect, [0.5, 0.0, 0.5, 1.0]);

        // Preview dragging the right horizontal arm to 30/70 top/bottom.
        assert!(apply_transpose(
            &mut layout,
            "root",
            right_arm.transpose.unwrap(),
            0.3
        ));
        let outer = layout.split.as_ref().unwrap();
        assert_eq!(outer.direction, "horizontal");
        assert_eq!(outer.ratio, 0.5);
        let left_col = outer.before.split.as_ref().unwrap();
        assert_eq!(left_col.direction, "vertical");
        assert_eq!(left_col.ratio, 0.5);
        assert_eq!(left_col.before.block_id.as_deref(), Some("a"));
        assert_eq!(left_col.after.block_id.as_deref(), Some("c"));
        let right_col = outer.after.split.as_ref().unwrap();
        assert_eq!(right_col.direction, "vertical");
        assert_eq!(right_col.ratio, 0.3);
        assert_eq!(right_col.before.block_id.as_deref(), Some("b"));
        assert_eq!(right_col.before.rect, [0.5, 0.0, 0.5, 0.3]);
        assert_eq!(right_col.after.block_id.as_deref(), Some("d"));
        assert_eq!(right_col.after.rect, [0.5, 0.3, 0.5, 0.7]);
    }

    #[test]
    fn snap_targets_ignore_descendant_splits_inside_dragged_subtree() {
        let layout: LayoutNode = serde_json::from_value(json!({
            "rect": [0.0, 0.0, 1.0, 1.0],
            "split": {
                "split_id": "outer", "direction": "horizontal", "ratio": 0.4,
                "before": {"block_id": "a", "rect": [0.0, 0.0, 0.4, 1.0]},
                "after": {
                    "rect": [0.4, 0.0, 0.6, 1.0],
                    "split": {
                        "split_id": "inner", "direction": "horizontal", "ratio": 0.5,
                        "before": {"block_id": "b", "rect": [0.4, 0.0, 0.3, 1.0]},
                        "after": {"block_id": "c", "rect": [0.7, 0.0, 0.3, 1.0]}
                    }
                }
            }
        }))
        .unwrap();
        let outer = Divider {
            split_id: "outer".into(),
            horizontal: true,
            rect: [0.0, 0.0, 1.0, 1.0],
            parent_rect: [0.0, 0.0, 1.0, 1.0],
            ratio: 0.4,
            transpose: None,
        };
        let targets = collect_snap_targets(Some(&layout), &outer);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].ratio, 0.5);
    }
}
