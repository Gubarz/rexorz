//! Resolve directional tile actions against one server view. Divider percentages
//! are relative to their own split, including inside nested layouts.
use super::{Direction, LayoutNode, LayoutSplit};
use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TileEdit {
    Swap { direction: Direction, wrap: bool },
    Resize { direction: Direction, amount: f32 },
}

fn leaves<'a>(node: &'a LayoutNode, out: &mut Vec<(&'a str, [f32; 4])>) {
    if let Some(id) = node.block_id.as_deref() {
        out.push((id, node.rect));
    } else if let Some(split) = &node.split {
        leaves(&split.before, out);
        leaves(&split.after, out);
    }
}

fn edge_leaf(node: &LayoutNode) -> Option<&str> {
    match &node.split {
        Some(split) => edge_leaf(&split.before),
        None => node.block_id.as_deref(),
    }
}

type SplitBounds<'a> = (&'a LayoutSplit, [f32; 4]);

fn border<'a>(
    node: &'a LayoutNode,
    block: &str,
    axis: &str,
    positive: bool,
) -> (bool, Option<SplitBounds<'a>>, Option<SplitBounds<'a>>) {
    let Some(split) = &node.split else {
        return (node.block_id.as_deref() == Some(block), None, None);
    };
    for (before, child) in [(true, &split.before), (false, &split.after)] {
        let (found, mut preferred, mut fallback) = border(child, block, axis, positive);
        if found {
            if split.direction == axis {
                if before == positive {
                    preferred.get_or_insert((split, node.rect));
                } else {
                    fallback.get_or_insert((split, node.rect));
                }
            }
            return (true, preferred, fallback);
        }
    }
    (false, None, None)
}

/// Collect stationary snap targets for a keyboard resize: 50% center plus any
/// parallel splits elsewhere in the same layout tree (excluding this split's subtree).
fn collect_resize_snap_ratios(
    root: &LayoutNode,
    target_id: &str,
    direction: &str,
    target_rect: [f32; 4],
    axis: usize,
) -> Vec<f32> {
    let mut targets = vec![0.5_f32];
    let span = target_rect[axis + 2];
    if span <= f32::EPSILON {
        return targets;
    }

    fn walk(
        node: &LayoutNode,
        target_id: &str,
        direction: &str,
        target_rect: [f32; 4],
        axis: usize,
        out: &mut Vec<f32>,
    ) {
        let Some(split) = &node.split else { return };
        if split.split_id == target_id {
            return;
        }
        if split.direction == direction {
            let pos = node.rect[axis] + node.rect[axis + 2] * split.ratio;
            let ratio = (pos - target_rect[axis]) / target_rect[axis + 2];
            if ratio.is_finite() && (0.01..=0.99).contains(&ratio) {
                out.push(ratio);
            }
        }
        walk(&split.before, target_id, direction, target_rect, axis, out);
        walk(&split.after, target_id, direction, target_rect, axis, out);
    }

    walk(root, target_id, direction, target_rect, axis, &mut targets);
    targets
}

/// Snap a discrete keyboard resize step when moving toward/crossing center or an
/// aligned sibling split, without getting stuck when starting on that target.
fn snap_keyboard_ratio(start: f32, delta: f32, targets: &[f32]) -> f32 {
    let raw = (start + delta).clamp(0.01, 0.99);
    let step = delta.abs();
    if step <= 1e-6 {
        return raw;
    }
    let landing_margin = (step * 0.25).min(0.01);
    let mut best: Option<(f32, f32)> = None;
    for &target in targets {
        let offset = target - start;
        // Skip targets we are already sitting on or moving away from.
        if offset.abs() <= 1e-4 || offset.signum() != delta.signum() {
            continue;
        }
        let crossed = (start - target) * (raw - target) <= 0.0;
        let near_landing = (raw - target).abs() <= landing_margin;
        if crossed || near_landing {
            let dist = offset.abs();
            let replace = match best {
                None => true,
                Some((best_dist, best_target)) => {
                    if (dist - best_dist).abs() <= 1e-4 {
                        (target - 0.5).abs() < (best_target - 0.5).abs()
                    } else {
                        dist < best_dist
                    }
                }
            };
            if replace {
                best = Some((dist, target));
            }
        }
    }
    best.map_or(raw, |(_, target)| target.clamp(0.01, 0.99))
}

impl TileEdit {
    pub fn request(self, root: &LayoutNode, block: &str) -> Option<(&'static str, Value)> {
        let direction = match self {
            Self::Swap { direction, .. } | Self::Resize { direction, .. } => direction,
        };
        let axis = usize::from(matches!(direction, Direction::Up | Direction::Down));
        let positive = matches!(direction, Direction::Right | Direction::Down);
        match self {
            Self::Resize { amount, .. } => {
                let (_, preferred, fallback) =
                    border(root, block, ["horizontal", "vertical"][axis], positive);
                let (split, rect) = preferred.or(fallback)?;
                if !split.ratio.is_finite() || !amount.is_finite() {
                    return None;
                }
                let delta = if positive { amount } else { -amount } / 100.;
                let targets =
                    collect_resize_snap_ratios(root, &split.split_id, &split.direction, rect, axis);
                let ratio = snap_keyboard_ratio(split.ratio, delta, &targets);
                Some((
                    "session.resize_pane",
                    json!({"direction":split.direction,"ratio":ratio,
                    "before_block_id":edge_leaf(&split.before)?,"after_block_id":edge_leaf(&split.after)?}),
                ))
            }
            Self::Swap { wrap, .. } => {
                let mut tiles = Vec::new();
                leaves(root, &mut tiles);
                let rect = tiles.iter().find(|(id, _)| *id == block)?.1;
                let cross = 1 - axis;
                let width = root.rect[axis + 2];
                let near = if positive {
                    rect[axis] + rect[axis + 2]
                } else {
                    rect[axis]
                };
                let other = tiles
                    .into_iter()
                    .filter_map(|(id, b)| {
                        if id == block {
                            return None;
                        }
                        let overlap = (rect[cross] + rect[cross + 2]).min(b[cross] + b[cross + 2])
                            - rect[cross].max(b[cross]);
                        if overlap <= f32::EPSILON {
                            return None;
                        }
                        let gap = if positive {
                            b[axis] - near
                        } else {
                            near - b[axis] - b[axis + 2]
                        };
                        let wrapped = gap < -1e-5;
                        if wrapped && !wrap {
                            return None;
                        }
                        Some((
                            id,
                            wrapped,
                            if wrapped { gap + width } else { gap },
                            overlap,
                        ))
                    })
                    .min_by(|a, b| {
                        a.1.cmp(&b.1)
                            .then(a.2.total_cmp(&b.2))
                            .then(b.3.total_cmp(&a.3))
                    })?
                    .0;
                Some((
                    "session.swap_blocks",
                    json!({"block_id":block,"other_block_id":other}),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_resize_snaps_to_center_and_sibling_alignment_without_sticking() {
        let root: LayoutNode = serde_json::from_value(json!({
            "rect": [0.0, 0.0, 1.0, 1.0],
            "split": {
                "split_id": "root", "direction": "horizontal", "ratio": 0.5,
                "before": {
                    "rect": [0.0, 0.0, 0.5, 1.0],
                    "split": {
                        "split_id": "left", "direction": "vertical", "ratio": 0.37,
                        "before": {"block_id": "a", "rect": [0.0, 0.0, 0.5, 0.37]},
                        "after": {"block_id": "c", "rect": [0.0, 0.37, 0.5, 0.63]}
                    }
                },
                "after": {
                    "rect": [0.5, 0.0, 0.5, 1.0],
                    "split": {
                        "split_id": "right", "direction": "vertical", "ratio": 0.40,
                        "before": {"block_id": "b", "rect": [0.5, 0.0, 0.5, 0.40]},
                        "after": {"block_id": "d", "rect": [0.5, 0.40, 0.5, 0.60]}
                    }
                }
            }
        }))
        .unwrap();

        // Resizing pane `b` upward by 5% crosses left sibling's 0.37 -> snaps cleanly to 0.37.
        let (_, args) = TileEdit::Resize {
            direction: Direction::Up,
            amount: 5.0,
        }
        .request(&root, "b")
        .unwrap();
        assert!((args["ratio"].as_f64().unwrap() - 0.37).abs() < 1e-5);

        // Moving back across center from 0.482 -> snaps cleanly to exact 0.5.
        assert_eq!(snap_keyboard_ratio(0.482, 0.05, &[0.5]), 0.5);
        // Once centered at 0.5, resizing past center advances cleanly without sticking.
        assert!((snap_keyboard_ratio(0.5, 0.05, &[0.5]) - 0.55).abs() < 1e-6);
        assert!((snap_keyboard_ratio(0.5, -0.05, &[0.5]) - 0.45).abs() < 1e-6);
        // Moving away from center never pulls backwards.
        assert!((snap_keyboard_ratio(0.504, 0.05, &[0.5]) - 0.554).abs() < 1e-6);
    }
}
