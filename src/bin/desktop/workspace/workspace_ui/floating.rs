//! Floating layers use the server's window-coordinate space and stacking order.
use super::{Caller, WorkspaceUi, actions::workspace_direction, label, layout_actions::Close};
use crate::config::preferences::{Change, Preferences};
use crate::presentation::{Chrome, hint, line_icon};
use crate::workspace::selection;
use gpui::{
    AppContext, Bounds, Context, DispatchPhase, InteractiveElement, IntoElement, MouseButton,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, StatefulInteractiveElement,
    Styled, Window, canvas, div, prelude::FluentBuilder, px, relative, rgb,
};
use rex_api::workspace::{
    LayoutAction, SessionView, TileEdit, WorkspaceAction, WorkspaceBlock, WorkspaceLayer,
    WorkspaceWindow,
};
use rex_commands::{
    direction::Direction,
    floating::{Adjustment, FloatCommand},
};
use rex_config::preferences::MinimizedCorner;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct MinimizedDrag {
    layer: String,
    title: String,
}

impl Render for MinimizedDrag {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        div()
            .rounded_full()
            .px_2()
            .py_1()
            .bg(rgb(c.selected))
            .text_color(rgb(c.text))
            .child(self.title.clone())
    }
}

struct Placement {
    window: String,
    layer: String,
    bounds: [f32; 4],
    zoomed_block: Option<String>,
}

impl Placement {
    fn layer_index(&self, tab: &WorkspaceWindow) -> Option<usize> {
        if self.window != tab.window_id
            || (tab.zoomed_block_id.is_some() && tab.zoomed_block_id != self.zoomed_block)
        {
            return None;
        }
        tab.layers
            .iter()
            .position(|l| l.layer_id == self.layer && l.kind != "tiled" && !minimized(l))
    }

    fn visible_in(&self, tab: &WorkspaceWindow) -> bool {
        self.layer_index(tab).is_some()
    }

    fn project(&self, tab: &mut WorkspaceWindow) {
        let Some(index) = self.layer_index(tab) else {
            return;
        };
        // Show the pulled-down layer while Rex processes the unzoom and resize.
        tab.zoomed_block_id = None;
        let layer = &mut tab.layers[index];
        if layer.bounds != self.bounds {
            layer.bounds = self.bounds;
            if let Some(layout) = &mut layer.layout {
                super::divider::reflow(layout, self.bounds);
            }
        }
    }
}

struct Drag {
    placement: Placement,
    initial: [f32; 4],
    origin: Point<Pixels>,
    // -1 denotes the leading edge, +1 the trailing edge. [0,0] moves the layer.
    edges: [i8; 2],
    block: Option<String>,
    restore_size: Option<[f32; 2]>,
    unsnapped: bool,
    snap: Option<Snap>,
    last_sent: Option<(Instant, [f32; 4])>,
    receipt: Option<u64>,
}

impl Drag {
    fn waiting_for_pull(&self) -> bool {
        self.placement.zoomed_block.is_some() && !self.unsnapped
    }
}

const SNAP_EDGE: f32 = 18.;
const FLOATING_SPAN_WITH_DRAG_ROOM: f32 = 0.8;

#[derive(PartialEq)]
enum Snap {
    Tab,
    Zoom,
    Half([f32; 4]),
}

pub(super) struct SnapRestore {
    session: String,
    snapped: [f32; 4],
    size: [f32; 2],
}

pub(super) fn retain_restores(restores: &mut HashMap<String, SnapRestore>, view: &SessionView) {
    restores.retain(|id, restore| {
        restore.session != view.session_id
            || view.windows.iter().any(|tab| {
                tab.layers
                    .iter()
                    .any(|layer| &layer.layer_id == id && layer.kind != "tiled")
            })
    });
}

#[derive(Default)]
pub(super) struct State {
    active: Option<Drag>,
    pending: Vec<(u64, Placement)>,
}

impl State {
    pub(super) fn dragging(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn settle(&mut self, request: u64) {
        if let Some(drag) = &mut self.active
            && drag.receipt == Some(request)
        {
            drag.receipt = None;
        }
        self.pending.retain(|(id, _)| *id != request);
    }

    fn bounds(&self, tab: &WorkspaceWindow, layer: &WorkspaceLayer) -> [f32; 4] {
        self.active
            .iter()
            .map(|drag| &drag.placement)
            .chain(self.pending.iter().map(|(_, placement)| placement))
            .find(|p| p.window == tab.window_id && p.layer == layer.layer_id)
            .map_or(layer.bounds, |p| p.bounds)
    }

    fn sent_resize(&mut self, drag: &mut Drag) {
        let placement = &drag.placement;
        // The worker may coalesce a prior release into this write.
        self.pending.retain(|(_, previous)| {
            previous.window != placement.window || previous.layer != placement.layer
        });
        drag.last_sent = Some((Instant::now(), placement.bounds));
    }

    fn record(&mut self, drag: Drag, done: bool) {
        if !done {
            self.active = Some(drag);
        } else if let Some(request) = drag.receipt {
            self.pending.push((request, drag.placement));
        }
    }

    pub(super) fn project(
        &mut self,
        windows: &[WorkspaceWindow],
        current: Option<&WorkspaceWindow>,
        preview: &mut Option<WorkspaceWindow>,
    ) {
        self.pending
            .retain(|(_, placement)| windows.iter().any(|tab| placement.visible_in(tab)));
        let _ = self
            .active
            .take_if(|drag| current.is_none_or(|tab| !drag.placement.visible_in(tab)));
        let Some(tab) = current else { return };
        let active = self
            .active
            .iter()
            .filter(|drag| !drag.waiting_for_pull())
            .map(|drag| &drag.placement);
        for placement in self
            .pending
            .iter()
            .map(|(_, placement)| placement)
            .chain(active)
        {
            if placement.window == tab.window_id {
                placement.project(preview.get_or_insert_with(|| tab.clone()));
            }
        }
    }
}

fn minimized(layer: &WorkspaceLayer) -> bool {
    layer.state.as_deref() == Some("minimized")
}

fn owner<'a>(tab: &'a WorkspaceWindow, block: &str) -> Option<&'a WorkspaceLayer> {
    tab.layers
        .iter()
        .find(|l| l.blocks.iter().any(|b| b.block_id == block))
}

fn floating_snap(workspace: Bounds<Pixels>, point: Point<Pixels>) -> Option<Snap> {
    if point.x < workspace.left() - px(6.)
        || point.x > workspace.right() + px(6.)
        || point.y < px(0.)
        || point.y >= workspace.bottom()
    {
        return None;
    }
    let edge = px(SNAP_EDGE);
    if point.x < workspace.left() + edge {
        Some(Snap::Half([0., 0., 0.5, 1.]))
    } else if point.x > workspace.right() - edge {
        Some(Snap::Half([0.5, 0., 0.5, 1.]))
    } else {
        (point.y < workspace.top() + edge).then_some(Snap::Zoom)
    }
}

fn adjusted(initial: [f32; 4], edges: [i8; 2], delta: [f32; 2], minimum: [f32; 2]) -> [f32; 4] {
    let mut result = initial;
    for axis in 0..2 {
        let start = initial[axis];
        let length = initial[axis + 2];
        let end = (start + length).min(1.);
        let min = minimum[axis].min(length);
        if edges == [0, 0] {
            result[axis] = (start + delta[axis]).clamp(0., (1. - length).max(0.));
        } else if edges[axis] < 0 {
            result[axis] = (start + delta[axis]).clamp(0., (end - min).max(0.));
            result[axis + 2] = end - result[axis];
        } else if edges[axis] > 0 {
            result[axis + 2] = (length + delta[axis]).clamp(min, (1. - start).max(min));
        }
    }
    result
}

fn tile_edit(direction: Direction, operation: Adjustment) -> Option<TileEdit> {
    let direction = workspace_direction(direction);
    Some(match operation {
        Adjustment::Resize { percent } => TileEdit::Resize {
            direction,
            amount: percent?,
        },
        Adjustment::Move { wrap } => TileEdit::Swap {
            direction,
            wrap: wrap?,
        },
    })
}

impl WorkspaceUi {
    pub(super) fn floating_tab_region(&self, index: usize, colors: Chrome) -> gpui::AnyElement {
        let region = self.appearance.floating_tab_bounds[index].clone();
        let eligible = self
            .floating
            .active
            .as_ref()
            .is_some_and(|drag| drag.snap == Some(Snap::Tab));
        canvas(
            move |bounds, _, _| region.set(Some(bounds)),
            move |bounds, (), window, _| {
                if eligible && bounds.contains(&window.mouse_position()) {
                    window.paint_quad(gpui::quad(
                        bounds.inset(px(1.)),
                        px(5.),
                        gpui::rgba((colors.accent << 8) | 0x24),
                        px(1.),
                        rgb(colors.accent),
                        gpui::BorderStyle::Solid,
                    ));
                }
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn floating_tab_eligible(&self, drag: &Drag, tab: &WorkspaceWindow) -> bool {
        !self.connection.identity.read_only
            && self.role.is_workspace()
            && drag.edges == [0, 0]
            && drag.block.as_ref().is_some_and(|id| {
                drag.placement.layer_index(tab).is_some_and(|index| {
                    let panes = &tab.layers[index].blocks;
                    panes.len() == 1 && panes[0].block_id == *id
                })
            })
    }

    pub(super) fn floating_snap_guide(&self, c: Chrome) -> Option<gpui::AnyElement> {
        let rect = match self.floating.active.as_ref()?.snap.as_ref()? {
            Snap::Tab => return None,
            Snap::Zoom => [0., 0., 1., 1.],
            Snap::Half(bounds) => *bounds,
        };
        Some(
            div()
                .absolute()
                .left(relative(rect[0]))
                .top(relative(rect[1]))
                .w(relative(rect[2]))
                .h(relative(rect[3]))
                .p(px(8.))
                .child(
                    div()
                        .size_full()
                        .rounded(px(9.))
                        .bg(gpui::rgba((c.accent << 8) | 0x30))
                        .border_2()
                        .border_color(rgb(c.accent)),
                )
                .into_any_element(),
        )
    }

    pub(super) fn minimize_floating_pane(&self, block: &str) -> Option<WorkspaceAction> {
        if self.connection.identity.read_only || self.connection.session.commands.is_none() {
            return None;
        }
        let tab = self.tab()?;
        let layer = owner(tab, block).filter(|l| l.kind != "tiled" && !minimized(l))?;
        tab.layers
            .iter()
            .any(|other| {
                other.layer_id != layer.layer_id && !minimized(other) && !other.blocks.is_empty()
            })
            .then(|| WorkspaceAction::SetFloating {
                layer_id: layer.layer_id.clone(),
                minimized: true,
                focus: false,
            })
    }

    pub(super) fn floating_toggle(&self, block: &str) -> Option<(&'static str, WorkspaceAction)> {
        if self.connection.identity.read_only || self.connection.session.commands.is_none() {
            return None;
        }
        let tab = self.tab()?;
        let layer = owner(tab, block).filter(|layer| !minimized(layer))?;
        if layer.kind == "tiled" {
            let zoomed = tab.zoomed_block_id.as_deref();
            let (_, mut bounds) = selection::unzoomed_blocks(tab)
                .into_iter()
                .find(|(pane, _)| pane.block_id == block && zoomed.is_none_or(|id| id == block))?;
            if zoomed.is_some() {
                for axis in 0..2 {
                    let span = bounds[axis + 2];
                    let floating_span = span.min(FLOATING_SPAN_WITH_DRAG_ROOM);
                    bounds[axis] += (span - floating_span) * 0.5;
                    bounds[axis + 2] = floating_span;
                }
            }
            return Some((
                "Pop Out",
                WorkspaceAction::FloatBlock {
                    block_id: block.into(),
                    bounds,
                },
            ));
        }
        if let Some(anchor) = tab
            .layers
            .iter()
            .find(|layer| layer.kind == "tiled")
            .and_then(|layer| layer.blocks.first())
        {
            Some((
                "Pop In",
                WorkspaceAction::DockBlock {
                    block_id: block.into(),
                    anchor: anchor.block_id.clone(),
                },
            ))
        } else {
            Some((
                "Pop In to New Tab",
                WorkspaceAction::Layout(LayoutAction::MovePane {
                    window_id: tab.window_id.clone(),
                    block_id: block.into(),
                    destination: None,
                }),
            ))
        }
    }

    pub(super) fn floating_pop_button(
        &self,
        block: &str,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        const WINDOW: &[(u8, u8)] = &[(12, 9), (12, 14), (2, 14), (2, 4), (8, 4)];
        const SHAFT: &[(u8, u8)] = &[(7, 9), (14, 2)];
        const OUT: &[&[(u8, u8)]] = &[WINDOW, SHAFT, &[(9, 2), (14, 2), (14, 7)]];
        const IN: &[&[(u8, u8)]] = &[WINDOW, SHAFT, &[(11, 9), (7, 9), (7, 5)]];
        let (title, action) = self.floating_toggle(block)?;
        let strokes = if matches!(action, WorkspaceAction::FloatBlock { .. }) {
            OUT
        } else {
            IN
        };
        Some(
            self.floating_button(title, block, line_icon(strokes), c, cx, |ui, block| {
                ui.floating_toggle(block).map(|(_, action)| action)
            }),
        )
    }

    pub(super) fn floating_minimize_button(
        &self,
        block: &str,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        self.minimize_floating_pane(block)?;
        Some(self.floating_button(
            "Minimize Floating Pane",
            block,
            line_icon(&[&[(3, 8), (13, 8)]]),
            c,
            cx,
            Self::minimize_floating_pane,
        ))
    }

    fn floating_button(
        &self,
        title: &'static str,
        block: &str,
        icon: gpui::AnyElement,
        c: Chrome,
        cx: &mut Context<Self>,
        action: fn(&Self, &str) -> Option<WorkspaceAction>,
    ) -> gpui::AnyElement {
        let block = block.to_owned();
        div()
            .id(title)
            .w(px(24.))
            .h(px(25.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .cursor_pointer()
            .text_color(gpui::rgba((c.text << 8) | 0x99))
            .hover(move |s| s.bg(rgb(c.hover)).text_color(rgb(c.text)))
            .tooltip(move |window, cx| hint(title, window, cx))
            .child(icon)
            .on_click(cx.listener(move |ui, _, _, cx| {
                cx.stop_propagation();
                if let Some(wire) = action(ui, &block) {
                    ui.send(wire, cx);
                }
            }))
            .into_any_element()
    }

    pub(super) fn can_float_action(&self, command: &FloatCommand) -> bool {
        if self.connection.identity.read_only || self.connection.session.commands.is_none() {
            return false;
        }
        let Some(tab) = self.tab() else {
            return false;
        };
        let active = || self.active_id().and_then(|id| owner(tab, id));
        let can_hide = || {
            tab.layers
                .iter()
                .filter(|l| !minimized(l) && !l.blocks.is_empty())
                .nth(1)
                .is_some()
        };
        match *command {
            FloatCommand::InvalidDirection => false,
            FloatCommand::New => true,
            FloatCommand::Lower | FloatCommand::Close => {
                active().is_some_and(|l| l.kind != "tiled" && !minimized(l))
            }
            FloatCommand::Toggle => self
                .active_id()
                .and_then(|block| self.floating_toggle(block))
                .is_some(),
            FloatCommand::Minimize => {
                tab.layers.iter().any(minimized)
                    || (can_hide() && active().is_some_and(|l| l.kind != "tiled"))
            }
            FloatCommand::MinimizeAll => {
                tab.layers.iter().any(minimized)
                    || (can_hide()
                        && tab
                            .layers
                            .iter()
                            .any(|l| l.kind == "tiled" && !l.blocks.is_empty()))
            }
            FloatCommand::Adjust {
                direction,
                operation,
                ..
            } => active().is_some_and(|layer| {
                if layer.kind != "tiled" {
                    return true;
                }
                layer
                    .layout
                    .as_ref()
                    .zip(self.active_id())
                    .and_then(|(root, block)| tile_edit(direction, operation)?.request(root, block))
                    .is_some()
            }),
        }
    }

    pub(super) fn perform_float_action(
        &mut self,
        command: FloatCommand,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tab() else { return };
        let block = self.active_id().unwrap_or_default();
        let wire = match command {
            FloatCommand::InvalidDirection => return,
            FloatCommand::Lower => {
                let Some(layer) = owner(tab, block) else {
                    return;
                };
                WorkspaceAction::LowerLayer(layer.layer_id.clone())
            }
            FloatCommand::Close => {
                let Some(layer) = owner(tab, block) else {
                    return;
                };
                return self.request_close(
                    self.connection.identity.id,
                    Close::Layer(layer.layer_id.clone()),
                    caller,
                    window,
                    cx,
                );
            }
            FloatCommand::New => WorkspaceAction::NewFloating {
                window_id: tab.window_id.clone(),
                bounds: [0.1, 0.1, 0.8, 0.6],
            },
            FloatCommand::Toggle => {
                let Some((_, action)) = self.floating_toggle(block) else {
                    return;
                };
                action
            }
            FloatCommand::Minimize => {
                if let Some(action) = self.minimize_floating_pane(block) {
                    action
                } else {
                    let Some(layer) = tab.layers.iter().rev().find(|l| minimized(l)) else {
                        return;
                    };
                    WorkspaceAction::SetFloating {
                        layer_id: layer.layer_id.clone(),
                        minimized: false,
                        focus: true,
                    }
                }
            }
            FloatCommand::MinimizeAll => {
                let hide = !tab.layers.iter().any(minimized);
                WorkspaceAction::SetFloatingGroup {
                    layers: tab
                        .layers
                        .iter()
                        .filter(|l| l.kind != "tiled" && minimized(l) != hide)
                        .map(|l| l.layer_id.clone())
                        .collect(),
                    minimized: hide,
                }
            }
            FloatCommand::Adjust {
                direction,
                pixels,
                operation,
            } => {
                let Some(layer) = owner(tab, block) else {
                    return;
                };
                if layer.kind == "tiled" {
                    let Some(edit) = tile_edit(direction, operation) else {
                        return;
                    };
                    let mutation = LayoutAction::EditTile {
                        window: tab.window_id.clone(),
                        block: block.to_owned(),
                        edit,
                    };
                    self.send_with_hosts(
                        WorkspaceAction::Layout(mutation),
                        Vec::new(),
                        caller.take_receipt(),
                        cx,
                    );
                    return;
                }
                let size = window.viewport_size();
                let (axis, step) = match direction {
                    Direction::Left => (0, -pixels),
                    Direction::Right => (0, pixels),
                    Direction::Up => (1, -pixels),
                    Direction::Down => (1, pixels),
                };
                let mut delta = [0., 0.];
                delta[axis] = step / f32::from([size.width, size.height][axis]).max(1.);
                let mut edges = [0, 0];
                if matches!(operation, Adjustment::Resize { .. }) {
                    edges[axis] = 1;
                }
                WorkspaceAction::ResizeFloating {
                    layer_id: layer.layer_id.clone(),
                    bounds: adjusted(self.floating.bounds(tab, layer), edges, delta, [0.03, 0.03]),
                }
            }
        };
        self.send_with_hosts(wire, Vec::new(), caller.take_receipt(), cx);
    }

    pub(super) fn layer_to_raise(&self, block: &str) -> Option<String> {
        let tab = self.tab()?;
        let layer = owner(tab, block)?;
        let front = tab.layers.iter().rev().find(|l| !minimized(l))?;
        (layer.kind != "tiled" && layer.layer_id != front.layer_id).then(|| layer.layer_id.clone())
    }

    pub(super) fn floating_header(
        &self,
        header: gpui::Div,
        block: &WorkspaceBlock,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let Some(tab) = self.tab().filter(|t| {
            !self.connection.identity.read_only
                && t.zoomed_block_id
                    .as_ref()
                    .is_none_or(|zoomed| zoomed == &block.block_id)
        }) else {
            return header;
        };
        let Some(layer) = owner(tab, &block.block_id).filter(|l| l.kind != "tiled") else {
            return header;
        };
        let (tab_id, id) = (tab.window_id.clone(), layer.layer_id.clone());
        let block = block.block_id.clone();
        header.cursor_grab().on_mouse_down(
            MouseButton::Left,
            cx.listener(move |ui, event: &gpui::MouseDownEvent, _, _| {
                ui.begin_floating(&tab_id, &id, event.position, [0, 0], Some(&block));
            }),
        )
    }

    pub(super) fn floating_edges(
        &self,
        layer: &WorkspaceLayer,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let [x, y, w, h] = layer.bounds;
        let mut edges = div()
            .absolute()
            .left(relative(x))
            .top(relative(y))
            .w(relative(w))
            .h(relative(h));
        let tab = self.tab().map(|t| t.window_id.as_str()).unwrap_or_default();
        for [ex, ey] in [
            [-1, 0],
            [1, 0],
            [0, -1],
            [0, 1],
            [-1, -1],
            [-1, 1],
            [1, -1],
            [1, 1],
        ] {
            let (tab_id, id) = (tab.to_owned(), layer.layer_id.clone());
            let grip = div()
                .absolute()
                .when(ex < 0, |d| d.left_0())
                .when(ex > 0, |d| d.right_0())
                .when(ey < 0, |d| d.top_0())
                .when(ey > 0, |d| d.bottom_0())
                .when(ex == 0, |d| {
                    d.left(px(6.)).right(px(6.)).h(px(6.)).cursor_ns_resize()
                })
                .when(ey == 0, |d| {
                    d.top(px(6.)).bottom(px(6.)).w(px(6.)).cursor_ew_resize()
                })
                .when(ex != 0 && ey != 0, |d| {
                    d.size(px(10.))
                        .when(ex == ey, |d| d.cursor_nwse_resize())
                        .when(ex != ey, |d| d.cursor_nesw_resize())
                })
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |ui, event: &gpui::MouseDownEvent, _, cx| {
                        ui.begin_floating(&tab_id, &id, event.position, [ex, ey], None);
                        cx.stop_propagation();
                    }),
                );
            edges = edges.child(grip);
        }
        edges.into_any_element()
    }

    pub(super) fn track_floating(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let view = cx.entity();
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let view_move = view.clone();
                window.on_mouse_event(
                    move |event: &MouseMoveEvent, phase: DispatchPhase, window, cx| {
                        if phase.capture() && view_move.read(cx).floating.dragging() {
                            view_move.update(cx, |ui, cx| {
                                ui.drag_floating(
                                    event.position,
                                    bounds,
                                    event.pressed_button != Some(MouseButton::Left),
                                    event.modifiers.alt,
                                    cx,
                                );
                                ui.present_drag(window, cx);
                            });
                            cx.stop_propagation();
                        }
                    },
                );
                let view_up = view;
                window.on_mouse_event(move |event: &MouseUpEvent, phase: DispatchPhase, _, cx| {
                    if phase.capture()
                        && event.button == MouseButton::Left
                        && view_up.read(cx).floating.dragging()
                    {
                        view_up.update(cx, |ui, cx| {
                            ui.drag_floating(event.position, bounds, true, event.modifiers.alt, cx)
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn begin_floating(
        &mut self,
        window: &str,
        layer: &str,
        origin: Point<Pixels>,
        edges: [i8; 2],
        block: Option<&str>,
    ) {
        let Some(tab) = self.tab().filter(|tab| {
            tab.window_id == window
                && tab
                    .zoomed_block_id
                    .as_deref()
                    .is_none_or(|zoomed| edges == [0, 0] && block == Some(zoomed))
        }) else {
            return;
        };
        let Some(target) = tab
            .layers
            .iter()
            .find(|l| l.layer_id == layer && l.kind != "tiled" && !minimized(l))
        else {
            return;
        };
        // A second gesture can start before Rex acknowledges the first release.
        let initial = self.floating.bounds(tab, target);
        let initial_size = [initial[2], initial[3]];
        let restore_size = (edges == [0, 0])
            .then(|| {
                self.connection
                    .pane_registry
                    .floating_restore
                    .get(layer)
                    .filter(|restore| restore.snapped == initial)
                    .map_or(initial_size, |restore| restore.size)
                    .map(|span| {
                        if span >= 1. {
                            FLOATING_SPAN_WITH_DRAG_ROOM
                        } else {
                            span
                        }
                    })
            })
            .filter(|size| *size != initial_size || tab.zoomed_block_id.is_some());
        self.floating.active = Some(Drag {
            placement: Placement {
                window: window.into(),
                layer: layer.into(),
                bounds: initial,
                zoomed_block: tab.zoomed_block_id.clone(),
            },
            initial,
            origin,
            edges,
            block: block.map(str::to_owned),
            restore_size,
            unsnapped: false,
            snap: None,
            last_sent: None,
            receipt: None,
        });
    }

    pub(super) fn finish_floating(&mut self, cx: &mut Context<Self>) {
        if let Some(mut drag) = self.floating.active.take()
            && !drag.waiting_for_pull()
            && self.tab().is_some_and(|tab| drag.placement.visible_in(tab))
        {
            let rect = drag.placement.bounds;
            drag.snap = None;
            self.update_floating(drag, rect, true, cx);
        }
    }

    fn drag_floating(
        &mut self,
        point: Point<Pixels>,
        workspace: Bounds<Pixels>,
        done: bool,
        disable_snap: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(mut drag) = self.floating.active.take() else {
            return;
        };
        let Some(tab) = self.tab().filter(|tab| drag.placement.visible_in(tab)) else {
            cx.notify();
            return;
        };
        let moved = (point.x - drag.origin.x)
            .abs()
            .max((point.y - drag.origin.y).abs());
        let into_tab = moved >= px(6.)
            && self.floating_tab_eligible(&drag, tab)
            && self
                .appearance
                .floating_tab_bounds
                .iter()
                .any(|area| area.get().is_some_and(|bounds| bounds.contains(&point)));
        if !into_tab && drag.waiting_for_pull() {
            // Preserve title clicks and horizontal movement while zoomed.
            if point.y - drag.origin.y < px(6.) || point.y < workspace.top() + px(SNAP_EDGE) {
                if !done {
                    self.floating.active = Some(drag);
                }
                return;
            }
            if let Some(block) = &tab.zoomed_block_id {
                self.send(WorkspaceAction::ZoomBlock(block.clone()), cx);
            }
            // The grab started on the full-width title, with the free size
            // stored separately. Reuse the same grip calculation as side snaps.
            drag.initial = [0., 0., 1., 1.];
            drag.unsnapped = true;
        }
        let snap = if into_tab {
            Some(Snap::Tab)
        } else if !disable_snap && drag.block.is_some() && moved >= px(6.) {
            floating_snap(workspace, point)
        } else {
            None
        };
        if done {
            match snap {
                Some(Snap::Tab) => {
                    if let Some(block_id) = drag.block {
                        self.send(
                            WorkspaceAction::Layout(LayoutAction::MovePane {
                                window_id: drag.placement.window,
                                block_id,
                                destination: None,
                            }),
                            cx,
                        );
                    }
                    cx.notify();
                    return;
                }
                Some(Snap::Zoom) => {
                    if let Some(block) = drag.block {
                        self.send(WorkspaceAction::ZoomBlock(block), cx);
                    }
                    cx.notify();
                    return;
                }
                Some(Snap::Half(bounds)) => {
                    if let Some(view) = self
                        .connection
                        .session
                        .state
                        .as_ref()
                        .and_then(|state| state.view.as_ref())
                    {
                        self.connection.pane_registry.floating_restore.insert(
                            drag.placement.layer.clone(),
                            SnapRestore {
                                session: view.session_id.clone(),
                                snapped: bounds,
                                size: drag
                                    .restore_size
                                    .unwrap_or([drag.initial[2], drag.initial[3]]),
                            },
                        );
                    }
                    drag.snap = None;
                    self.update_floating(drag, bounds, true, cx);
                    return;
                }
                None => {}
            }
        }
        if snap != drag.snap {
            cx.notify();
        }
        if moved >= px(6.) && snap != Some(Snap::Half(drag.initial)) {
            drag.unsnapped = true;
        }
        drag.snap = snap;
        let width = f32::from(workspace.size.width).max(1.);
        let height = f32::from(workspace.size.height).max(1.);
        let delta = [
            f32::from(point.x - drag.origin.x) / width,
            f32::from(point.y - drag.origin.y) / height,
        ];
        let mut initial = drag.initial;
        if let Some([free_width, free_height]) = drag.restore_size.filter(|_| drag.unsnapped) {
            if free_width != initial[2] {
                // Keep the same relative grab point when the title changes width.
                let pointer_x = f32::from(drag.origin.x - workspace.left()) / width;
                let grip = ((pointer_x - initial[0]) / initial[2]).clamp(0., 1.);
                initial[0] = pointer_x - grip * free_width;
                initial[2] = free_width;
            }
            initial[3] = free_height;
        }
        let rect = adjusted(initial, drag.edges, delta, [110. / width, 60. / height]);
        self.update_floating(drag, rect, done, cx);
    }

    fn update_floating(
        &mut self,
        mut drag: Drag,
        rect: [f32; 4],
        done: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = rect != drag.placement.bounds;
        drag.placement.bounds = rect;
        let (unsent, due) = drag
            .last_sent
            .map_or((rect != drag.initial, true), |(at, last)| {
                (rect != last, at.elapsed() >= Duration::from_millis(45))
            });
        // The display tracks every pointer sample. Bound the number of slow
        // remote writes to one in flight plus the exact position on release.
        if drag.snap.is_none() && unsent && (done || (due && drag.receipt.is_none())) {
            drag.receipt = self.send_drag_geometry(
                WorkspaceAction::ResizeFloating {
                    layer_id: drag.placement.layer.clone(),
                    bounds: rect,
                },
                cx,
            );
            if drag.receipt.is_some() {
                self.floating.sent_resize(&mut drag);
            }
        }
        if done
            && self
                .connection
                .pane_registry
                .floating_restore
                .get(&drag.placement.layer)
                .is_some_and(|restore| restore.snapped != rect)
        {
            self.connection
                .pane_registry
                .floating_restore
                .remove(&drag.placement.layer);
        }
        self.floating.record(drag, done);
        if changed || done {
            cx.notify();
        }
    }

    pub(super) fn minimized_windows(
        &self,
        panels: gpui::Div,
        tab: &WorkspaceWindow,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        use MinimizedCorner::{BottomLeft, BottomRight, TopLeft, TopRight};
        let mut layers = tab
            .layers
            .iter()
            .filter(|layer| minimized(layer) && !layer.is_quick_terminal())
            .peekable();
        if layers.peek().is_none() {
            return panels;
        }
        let corner = cx.global::<Preferences>().window.minimized_corner;
        let mut dock = div()
            .absolute()
            .map(|d| match corner {
                TopLeft | BottomLeft => d.left(px(10.)),
                TopRight | BottomRight => d.right(px(10.)),
            })
            .map(|d| match corner {
                TopLeft | TopRight => d.top(px(9.)),
                BottomLeft | BottomRight => d.bottom(px(9.)),
            })
            .max_w_full()
            .flex()
            .gap(px(5.));
        for layer in layers {
            let name = layer
                .blocks
                .first()
                .and_then(|b| {
                    self.connection.session.state.as_ref().map(|s| {
                        s.display_title(
                            b,
                            cx.global::<Preferences>()
                                .flag(rex_config::options::terminal::PREFER_GENERATED),
                        )
                    })
                })
                .unwrap_or_default();
            let id = layer.layer_id.clone();
            let title = label(&name, "Floating Window");
            let drag = MinimizedDrag {
                layer: id.clone(),
                title: title.clone(),
            };
            dock = dock.child(
                div()
                    .id(gpui::SharedString::from(id.clone()))
                    .occlude()
                    .rounded_full()
                    .bg(rgb(c.panel))
                    .border_1()
                    .border_color(rgb(c.line))
                    .px(px(10.))
                    .py(px(4.))
                    .max_w(px(160.))
                    .truncate()
                    .shadow_sm()
                    .child(title)
                    .when(!self.connection.identity.read_only, |d| {
                        d.cursor_grab()
                            .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                            .on_click(cx.listener(move |ui, _, _, cx| {
                                ui.send(
                                    WorkspaceAction::SetFloating {
                                        layer_id: id.clone(),
                                        minimized: false,
                                        focus: true,
                                    },
                                    cx,
                                )
                            }))
                    }),
            );
        }
        let panels = panels.child(dock);
        if self.connection.identity.read_only {
            return panels;
        }
        let bounds = std::rc::Rc::new(std::cell::Cell::new(None));
        let measured = bounds.clone();
        // Pane surfaces occlude elements painted behind them. Place the passive
        // drop target above the panes so a release over a terminal reaches it.
        panels.child(
            div()
                .absolute()
                .inset_0()
                .child(
                    canvas(move |rect, _, _| measured.set(Some(rect)), |_, (), _, _| {})
                        .absolute()
                        .inset_0(),
                )
                .on_drop(cx.listener(move |ui, drag: &MinimizedDrag, window, cx| {
                    let Some(rect) = bounds.get() else {
                        return;
                    };
                    if !ui.tab().is_some_and(|t| {
                        t.layers
                            .iter()
                            .any(|l| l.layer_id == drag.layer && minimized(l))
                    }) {
                        return;
                    }
                    let point = window.mouse_position();
                    let center = rect.center();
                    let corner = match (point.x < center.x, point.y < center.y) {
                        (true, true) => TopLeft,
                        (false, true) => TopRight,
                        (true, false) => BottomLeft,
                        (false, false) => BottomRight,
                    };
                    if cx.global::<Preferences>().window.minimized_corner != corner {
                        ui.save_preference(Change::MinimizedCorner(corner), None, cx);
                    }
                })),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Drag, Placement, State};
    use gpui::px;
    use rex_api::workspace::WorkspaceWindow;

    const FREE: [f32; 4] = [0.25, 0.25, 0.5, 0.5];
    const LEFT: [f32; 4] = [0., 0., 0.5, 1.];
    const RIGHT: [f32; 4] = [0.5, 0., 0.5, 1.];

    fn window() -> WorkspaceWindow {
        serde_json::from_value(serde_json::json!({
            "window_id": "tab", "layers": [{
                "layer_id": "float", "kind": "floating", "blocks": [],
                "bounds": FREE, "layout": {"rect": FREE, "block_id": "a"}
            }]
        }))
        .unwrap()
    }

    fn drag(bounds: [f32; 4], receipt: Option<u64>) -> Drag {
        Drag {
            placement: Placement {
                window: "tab".into(),
                layer: "float".into(),
                bounds,
                zoomed_block: None,
            },
            initial: FREE,
            origin: gpui::point(px(0.), px(0.)),
            edges: [0, 0],
            block: Some("a".into()),
            restore_size: None,
            unsnapped: false,
            snap: None,
            last_sent: None,
            receipt,
        }
    }

    #[test]
    fn a_new_gesture_wins_over_an_unacknowledged_floating_release() {
        let tabs = [window()];
        let tab = &tabs[0];
        let mut state = State::default();
        state.record(drag(LEFT, Some(11)), true);
        assert_eq!(state.bounds(tab, &tab.layers[0]), LEFT);
        state.record(drag(RIGHT, None), false);
        let mut preview = None;
        state.project(&tabs, Some(tab), &mut preview);
        assert_eq!(
            preview.unwrap().layers[0].layout.as_ref().unwrap().rect,
            RIGHT
        );
        assert_eq!(tab.layers[0].bounds, FREE);

        let mut next = state.active.take().unwrap();
        next.receipt = Some(12);
        state.sent_resize(&mut next);
        state.record(next, true);
        assert_eq!(state.pending.len(), 1);
        state.settle(11);
        assert_eq!(state.bounds(tab, &tab.layers[0]), RIGHT);
        state.settle(12);
        assert_eq!(state.bounds(tab, &tab.layers[0]), FREE);
    }

    #[test]
    fn zoomed_title_waits_for_pull_and_minimized_layers_cancel_previews() {
        let mut tabs = [window()];
        tabs[0].zoomed_block_id = Some("a".into());
        let mut gesture = drag(LEFT, None);
        gesture.placement.zoomed_block = tabs[0].zoomed_block_id.clone();
        let mut state = State::default();
        state.record(gesture, false);
        let mut preview = None;
        state.project(&tabs, Some(&tabs[0]), &mut preview);
        assert!(preview.is_none());
        state.active.as_mut().unwrap().unsnapped = true;
        state.project(&tabs, Some(&tabs[0]), &mut preview);
        assert_eq!(preview.take().unwrap().zoomed_block_id, None);

        tabs[0].zoomed_block_id = None;
        tabs[0].layers[0].state = Some("minimized".into());
        state.pending.push((1, drag(RIGHT, None).placement));
        state.project(&tabs, Some(&tabs[0]), &mut preview);
        assert!(preview.is_none());
        assert!(!state.dragging());
        assert!(state.pending.is_empty());
    }

    #[test]
    fn an_older_layer_receipt_cannot_settle_the_current_drag() {
        let mut state = State::default();
        let mut prior = drag(LEFT, Some(1));
        prior.placement.layer = "other".into();
        state.record(prior, true);
        let mut current = drag(RIGHT, Some(2));
        state.sent_resize(&mut current);
        state.record(current, false);
        state.settle(1);
        assert!(state.pending.is_empty());
        let current = state.active.take().unwrap();
        assert_eq!(current.receipt, Some(2));
        state.record(current, true);
        let tab = window();
        assert_eq!(state.bounds(&tab, &tab.layers[0]), RIGHT);
        state.settle(2);
        assert_eq!(state.bounds(&tab, &tab.layers[0]), FREE);
    }
}
