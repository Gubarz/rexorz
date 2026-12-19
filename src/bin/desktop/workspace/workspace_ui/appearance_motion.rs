use super::appearance::{Motion, duration};
use super::*;
use crate::config::preferences::MinimizedCorner;
use gpui::{AnyElement, Div, Pixels, fill, relative};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Instant};

#[derive(Clone, Copy)]
pub(super) struct PaneVisual {
    pub(super) rect: [f32; 4],
    pub(super) opacity: f32,
    pub(super) moving: bool,
}

impl PaneVisual {
    fn settled(rect: [f32; 4]) -> Self {
        Self {
            rect,
            opacity: 1.,
            moving: false,
        }
    }
}

struct Transition {
    motion: Motion,
    start_alpha: f32,
    end_alpha: f32,
}

impl Transition {
    fn new(from: PaneVisual, rect: [f32; 4], opacity: f32, now: Instant) -> Self {
        Self {
            motion: Motion {
                start: from.rect,
                end: rect,
                since: now,
            },
            start_alpha: from.opacity,
            end_alpha: opacity,
        }
    }

    fn sample(&self, now: Instant, seconds: f32) -> PaneVisual {
        let t = self.motion.progress_at(now, seconds);
        let ease = super::appearance::ease_out(t);
        PaneVisual {
            rect: self.motion.at(t),
            opacity: self.start_alpha + (self.end_alpha - self.start_alpha) * ease,
            moving: t < 1.,
        }
    }
}

struct PaneTarget {
    rect: [f32; 4],
    float: Option<String>,
    title: String,
}

struct PaneMotion {
    target: PaneTarget,
    visual: PaneVisual,
    transition: Option<Transition>,
}

struct Ghost {
    title: String,
    transition: Transition,
}

#[derive(Default)]
pub(super) struct PaneAnimations {
    layout_tab: Option<(String, String)>,
    panes: HashMap<String, PaneMotion>,
    ghosts: Vec<Ghost>,
    prev_minimized_layers: HashSet<String>,
    zoomed: Option<String>,
    pub(super) above: Option<String>,
}

impl PaneAnimations {
    pub(super) fn visual(&self, id: &str, fallback: [f32; 4]) -> PaneVisual {
        self.panes
            .get(id)
            .map_or_else(|| PaneVisual::settled(fallback), |pane| pane.visual)
    }

    pub(super) fn moving(&self, id: &str) -> bool {
        self.panes.get(id).is_some_and(|pane| pane.visual.moving)
    }

    fn update(&mut self, targets: HashMap<String, PaneTarget>, frame: AnimationFrame<'_>) -> bool {
        let AnimationFrame {
            layout,
            tab,
            seconds,
            now,
            corner,
            pill_size,
        } = frame;
        let snap = self.layout_tab != layout || seconds <= 0.;
        self.layout_tab = layout;
        let first_layers: HashMap<_, _> = tab
            .into_iter()
            .flat_map(|tab| &tab.layers)
            .filter(|layer| layer.kind != "tiled")
            .map(|layer| {
                (
                    layer.layer_id.as_str(),
                    layer.state.as_deref() == Some("minimized"),
                )
            })
            .collect();
        let zoomed = tab.and_then(|tab| {
            tab.zoomed_block_id
                .as_ref()
                .or(tab.tiled_zoomed_block_id.as_ref())
        });
        let mut previous = std::mem::take(&mut self.panes);
        if snap {
            self.ghosts.clear();
            self.above = None;
        } else if zoomed.is_none() && self.zoomed.is_some() {
            self.above.clone_from(&self.zoomed);
        }
        self.zoomed = zoomed.cloned();
        let seams: HashMap<_, _> = if snap || zoomed.is_some() || self.above.is_some() {
            HashMap::new()
        } else {
            targets
                .iter()
                .filter(|(id, target)| target.float.is_none() && !previous.contains_key(*id))
                .filter_map(|(id, target)| {
                    split_seam(&targets, &previous, id, target.rect).map(|seam| (id.clone(), seam))
                })
                .collect()
        };
        for (id, target) in targets {
            let old = previous.remove(&id);
            let (from, transition) = if snap {
                (PaneVisual::settled(target.rect), None)
            } else if let Some(old) = old {
                let from = old
                    .transition
                    .as_ref()
                    .map_or(old.visual, |motion| motion.sample(now, seconds));
                let motion = if old.target.rect == target.rect {
                    old.transition
                } else {
                    Some(Transition::new(from, target.rect, 1., now))
                };
                (from, motion)
            } else {
                let from = if let Some(layer) = &target.float {
                    PaneVisual {
                        rect: if self.prev_minimized_layers.contains(layer) {
                            pill_rect(pill_size, corner)
                        } else {
                            scaled(target.rect, 0.92)
                        },
                        opacity: 0.,
                        moving: true,
                    }
                } else {
                    let seam = seams.get(&id).copied();
                    PaneVisual {
                        rect: seam.unwrap_or(target.rect),
                        opacity: if seam.is_some() { 1. } else { 0. },
                        moving: true,
                    }
                };
                (from, Some(Transition::new(from, target.rect, 1., now)))
            };
            self.panes.insert(
                id,
                PaneMotion {
                    target,
                    visual: from,
                    transition,
                },
            );
        }
        if !snap {
            let mut exiting_layers = HashSet::new();
            for pane in previous.into_values() {
                let Some(layer) = pane.target.float else {
                    continue;
                };
                let end = match first_layers.get(layer.as_str()) {
                    Some(false) => continue,
                    Some(true) => pill_rect(pill_size, corner),
                    None => scaled(pane.visual.rect, 0.92),
                };
                if exiting_layers.insert(layer) {
                    let from = pane
                        .transition
                        .as_ref()
                        .map_or(pane.visual, |motion| motion.sample(now, seconds));
                    self.ghosts.push(Ghost {
                        title: pane.target.title,
                        transition: Transition::new(from, end, 0., now),
                    });
                }
            }
        }
        self.prev_minimized_layers = first_layers
            .into_iter()
            .filter(|(_, minimized)| *minimized)
            .map(|(layer, _)| layer.to_owned())
            .collect();
        self.sample(now, seconds)
    }

    fn sample(&mut self, now: Instant, seconds: f32) -> bool {
        let mut animating = false;
        for pane in self.panes.values_mut() {
            if let Some(motion) = &pane.transition {
                pane.visual = motion.sample(now, seconds);
                if pane.visual.moving {
                    animating = true;
                } else {
                    pane.transition = None;
                }
            }
        }
        self.ghosts
            .retain(|ghost| ghost.transition.motion.progress_at(now, seconds) < 1.);
        if self.above.as_ref().is_some_and(|id| !self.moving(id)) {
            self.above = None;
        }
        animating || !self.ghosts.is_empty()
    }

    pub(super) fn ghost_cards(
        &self,
        c: Chrome,
        now: Instant,
        seconds: f32,
    ) -> impl Iterator<Item = Div> + '_ {
        self.ghosts.iter().map(move |ghost| {
            let PaneVisual {
                rect: [x, y, w, h],
                opacity,
                ..
            } = ghost.transition.sample(now, seconds);
            div()
                .absolute()
                .left(relative(x))
                .top(relative(y))
                .w(relative(w))
                .h(relative(h))
                .p(px(4.))
                .opacity(opacity)
                .child(
                    div()
                        .size_full()
                        .rounded(px(9.))
                        .border_1()
                        .border_color(rgb(c.line))
                        .bg(rgb(c.panel))
                        .overflow_hidden()
                        .child(
                            div()
                                .h(px(33.))
                                .w_full()
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .bg(rgb(c.panel))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(13.))
                                        .child(ghost.title.clone()),
                                ),
                        ),
                )
        })
    }
}

struct AnimationFrame<'a> {
    layout: Option<(String, String)>,
    tab: Option<&'a WorkspaceWindow>,
    seconds: f32,
    now: Instant,
    corner: MinimizedCorner,
    pill_size: [f32; 2],
}

impl WorkspaceUi {
    pub(super) fn animate_panes(
        &mut self,
        preview: Option<&WorkspaceWindow>,
        now: Instant,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let prefs = cx.global::<Preferences>();
        let dragging = preview.is_some()
            || self.divider_drag.is_some()
            || self.floating_drag.is_some()
            || self.appearance.sidebar_drag_active()
            || super::pane_drag::PaneDrag::active(cx).is_some();
        let mut motion = std::mem::take(&mut self.appearance.panes);
        let tab = preview.or_else(|| self.tab());
        let state = self.connection.session.state.as_ref();
        let session = state.and_then(|state| state.view.as_ref());
        let blocks = tab.map(Self::blocks).unwrap_or_default();
        let seconds = if dragging { 0. } else { duration(prefs) };
        let live = session
            .zip(tab)
            .map(|(view, tab)| (view.session_id.as_str(), tab.window_id.as_str()));
        let previous = motion
            .layout_tab
            .as_ref()
            .map(|(session, tab)| (session.as_str(), tab.as_str()));
        if live == previous
            && blocks.len() == motion.panes.len()
            && tab.and_then(|tab| {
                tab.zoomed_block_id
                    .as_ref()
                    .or(tab.tiled_zoomed_block_id.as_ref())
            }) == motion.zoomed.as_ref()
            && blocks.iter().all(|(block, rect)| {
                motion.panes.get(&block.block_id).is_some_and(|pane| {
                    pane.target.rect == *rect
                        && floating_layer(tab, &block.block_id).map(|layer| &layer.layer_id)
                            == pane.target.float.as_ref()
                })
            })
            && tab
                .into_iter()
                .flat_map(|tab| &tab.layers)
                .filter(|layer| {
                    layer.kind != "tiled" && layer.state.as_deref() == Some("minimized")
                })
                .map(|layer| motion.prev_minimized_layers.contains(&layer.layer_id))
                .fold((0, true), |(count, matches), item| {
                    (count + 1, matches && item)
                })
                == (motion.prev_minimized_layers.len(), true)
        {
            if motion.sample(now, seconds) {
                super::appearance::request_frame(window, "pane");
            }
            self.appearance.panes = motion;
            return;
        }
        let layout = live.map(|(session, tab)| (session.to_owned(), tab.to_owned()));
        let mut targets = HashMap::new();
        for (block, rect) in blocks {
            let float = floating_layer(tab, &block.block_id);
            let title = float.and(state).map_or_else(String::new, |state| {
                state.display_title(
                    block,
                    prefs.flag(crate::settings::options::terminal::PREFER_GENERATED),
                )
            });
            targets.insert(
                block.block_id.clone(),
                PaneTarget {
                    rect,
                    float: float.map(|layer| layer.layer_id.clone()),
                    title,
                },
            );
        }
        let size = window.viewport_size();
        let frame = AnimationFrame {
            layout,
            tab,
            seconds,
            now,
            corner: prefs.minimized_corner,
            pill_size: [
                f32::from(size.width).max(1.),
                f32::from(size.height).max(1.),
            ],
        };
        if motion.update(targets, frame) {
            super::appearance::request_frame(window, "pane");
        }
        self.appearance.panes = motion;
    }
}

fn floating_layer<'a>(
    tab: Option<&'a WorkspaceWindow>,
    id: &str,
) -> Option<&'a rex_api::workspace::WorkspaceLayer> {
    tab?.layers.iter().find(|layer| {
        layer.kind != "tiled" && layer.blocks.iter().any(|block| block.block_id == id)
    })
}

fn scaled([x, y, w, h]: [f32; 4], scale: f32) -> [f32; 4] {
    [
        x + w * (1. - scale) / 2.,
        y + h * (1. - scale) / 2.,
        w * scale,
        h * scale,
    ]
}

fn pill_rect([width, height]: [f32; 2], corner: MinimizedCorner) -> [f32; 4] {
    use MinimizedCorner::*;
    let w = (128. / width).min(0.5);
    let h = (28. / height).min(0.3);
    let x = 10. / width;
    let y = 9. / height;
    [
        if matches!(corner, TopLeft | BottomLeft) {
            x
        } else {
            1. - x - w
        },
        if matches!(corner, TopLeft | TopRight) {
            y
        } else {
            1. - y - h
        },
        w,
        h,
    ]
}

fn split_seam(
    targets: &HashMap<String, PaneTarget>,
    previous: &HashMap<String, PaneMotion>,
    id: &str,
    [x, y, w, h]: [f32; 4],
) -> Option<[f32; 4]> {
    let adjacent = |a: f32, b: f32| (a - b).abs() < 0.001;
    targets
        .iter()
        .filter_map(|(other, sibling)| {
            let prior = previous.get(other)?;
            let [ox, oy, ow, oh] = prior.target.rect;
            (other != id
                && sibling.float.is_none()
                && x + w / 2. >= ox
                && x + w / 2. <= ox + ow
                && y + h / 2. >= oy
                && y + h / 2. <= oy + oh
                && sibling.rect != prior.target.rect)
                .then_some(sibling.rect)
        })
        .find_map(|[sx, sy, sw, sh]| {
            if adjacent(y, sy) && adjacent(h, sh) {
                if adjacent(x, sx + sw) {
                    return Some([x + w, y, 0., h]);
                }
                if adjacent(x + w, sx) {
                    return Some([x, y, 0., h]);
                }
            }
            if adjacent(x, sx) && adjacent(w, sw) {
                if adjacent(y, sy + sh) {
                    return Some([x, y + h, w, 0.]);
                }
                if adjacent(y + h, sy) {
                    return Some([x, y, w, 0.]);
                }
            }
            None
        })
}

#[derive(Default)]
pub(super) struct TabIndicator {
    group: Option<(String, bool)>,
    selected: Option<String>,
    rect: Option<[f32; 4]>,
    motion: Option<Motion>,
}

pub(super) type TabMotion = Rc<RefCell<TabIndicator>>;
pub(super) type TabMeasure = Rc<RefCell<(Bounds<Pixels>, Option<Bounds<Pixels>>)>>;

impl TabIndicator {
    fn sample(
        &mut self,
        id: &str,
        group: &(String, bool),
        rect: [f32; 4],
        seconds: f32,
        now: Instant,
    ) -> ([f32; 4], bool) {
        let from = self
            .motion
            .map(|motion| motion.at(motion.progress_at(now, seconds)))
            .or(self.rect);
        if seconds <= 0. || self.group.as_ref() != Some(group) {
            self.motion = None;
        } else if self.selected.as_deref() != Some(id)
            || self.motion.is_some() && self.rect != Some(rect)
        {
            self.motion = from.filter(|from| *from != rect).map(|start| Motion {
                start,
                end: rect,
                since: now,
            });
        }
        self.rect = Some(rect);
        if self.group.as_ref() != Some(group) {
            self.group = Some(group.clone());
        }
        if self.selected.as_deref() != Some(id) {
            self.selected = Some(id.to_owned());
        }
        if let Some(motion) = self.motion {
            let t = motion.progress_at(now, seconds);
            if t < 1. {
                return (motion.at(t), true);
            }
            self.motion = None;
        }
        (rect, false)
    }
}

pub(super) fn tab_pill_background(measure: TabMeasure, c: Chrome, vertical: bool) -> AnyElement {
    let paint = measure.clone();
    canvas(
        move |bounds, _, _| measure.borrow_mut().0 = bounds,
        move |_, (), window, _| {
            if let Some(bounds) = paint.borrow().1 {
                let mut pill = fill(bounds, rgb(c.selected));
                if c.specular {
                    pill.border_widths.top = px(1.);
                    pill.border_color = gpui::rgba(0xffffff40).into();
                }
                window.paint_quad(pill.corner_radii(px(if vertical { 7. } else { 15. })));
            }
        },
    )
    .absolute()
    .top(px(if vertical { 0. } else { 2. }))
    .left(px(if vertical { 0. } else { 2. }))
    .size_0()
    .into_any_element()
}

pub(super) fn measure_tab_pill(
    measure: TabMeasure,
    motion: TabMotion,
    group: (String, bool),
    id: String,
    seconds: f32,
) -> AnyElement {
    canvas(
        move |bounds, window, _| {
            let mut frame = measure.borrow_mut();
            let origin = frame.0.origin;
            let offset = bounds.origin - origin;
            let rect = [
                f32::from(offset.x),
                f32::from(offset.y),
                f32::from(bounds.size.width),
                f32::from(bounds.size.height),
            ];
            let ([x, y, w, h], moving) =
                motion
                    .borrow_mut()
                    .sample(&id, &group, rect, seconds, Instant::now());
            frame.1 = Some(Bounds::new(
                gpui::point(origin.x + px(x), origin.y + px(y)),
                gpui::size(px(w), px(h)),
            ));
            if moving {
                super::appearance::request_frame(window, "tab");
            }
        },
        |_, (), _, _| {},
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn eased_motion_retargets_without_a_jump_and_stops_when_settled() {
        let now = Instant::now();
        let from = PaneVisual::settled([0., 0., 1., 1.]);
        let first = Transition::new(from, [0., 0., 0.5, 1.], 1., now);
        assert_eq!(super::super::appearance::ease_out(0.), 0.);
        assert_eq!(super::super::appearance::ease_out(1.), 1.);
        assert_eq!(first.sample(now, 0.24).rect, from.rect);
        let midway = now + Duration::from_millis(100);
        let current = first.sample(midway, 0.24);
        let next = Transition::new(current, [0.5, 0., 0.5, 1.], 1., midway);
        assert_eq!(next.sample(midway, 0.24).rect, current.rect);
        let resizes = (0..36)
            .filter(|step| {
                !next
                    .sample(midway + Duration::from_secs_f32(*step as f32 / 120.), 0.24)
                    .moving
                    && *step > 0
                    && next
                        .sample(
                            midway + Duration::from_secs_f32((*step - 1) as f32 / 120.),
                            0.24,
                        )
                        .moving
            })
            .count();
        assert_eq!(resizes, 1);
        assert!(!next.sample(midway, 0.).moving);
    }

    #[test]
    fn tab_indicator_settles_on_target_and_snaps_between_orientations() {
        let now = Instant::now();
        let mut state = TabIndicator::default();
        let group = ("session".to_owned(), false);
        let first = [10., 2., 90., 28.];
        let second = [110., 2., 70., 28.];
        assert_eq!(state.sample("a", &group, first, 0.24, now), (first, false));
        assert_eq!(state.sample("b", &group, second, 0.24, now), (first, true));
        let middle = state.sample("b", &group, second, 0.24, now + Duration::from_millis(90));
        assert!(middle.1 && (10. ..110.).contains(&middle.0[0]));
        assert_eq!(
            state.sample("b", &group, second, 0.24, now + Duration::from_millis(240)),
            (second, false)
        );
        assert!(state.motion.is_none());
        assert_eq!(
            state.sample("a", &("session".to_owned(), true), first, 0.24, now),
            (first, false)
        );
    }
}
