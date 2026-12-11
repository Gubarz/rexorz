//! Rearrange live tiled panes by dragging their headers.
use super::{
    tabs::{PaneDragHover, TabDrag},
    *,
};
use gpui::{
    App, BorderStyle, DispatchPhase, Div, DragMoveEvent, Global, HitboxBehavior, MouseUpEvent,
    Stateful, WeakEntity, quad, rgba,
};
use rex_api::workspace::LayoutAction;
use std::{cell::Cell, rc::Rc};

#[derive(Clone)]
pub(super) struct PaneDrag {
    pub(super) socket: PathBuf,
    pub(super) session: String,
    pub(super) window: String,
    pub(super) block: String,
    pub(super) hover: Rc<PaneDragHover>,
    title: String,
}

struct Badge {
    drag: PaneDrag,
    offset: Point<Pixels>,
}

impl Render for Badge {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        div().child(
            div()
                .relative()
                .left(self.offset.x + px(12.))
                .top(self.offset.y + px(12.))
                .max_w(px(240.))
                .truncate()
                .rounded_md()
                .px_2()
                .py_1()
                .bg(rgb(c.panel))
                .border_1()
                .border_color(rgb(c.line))
                .text_color(rgb(c.text))
                .text_size(px(12.))
                .child(self.drag.title.clone()),
        )
    }
}

// GPUI owns the badge until drop or cancellation. A weak handle lets any
// workspace draw targets for that gesture without keeping the drag alive.
struct ActivePaneDrag(WeakEntity<Badge>);
impl Global for ActivePaneDrag {}

impl PaneDrag {
    pub(super) fn active(cx: &App) -> Option<&Self> {
        if !cx.has_active_drag() {
            return None;
        }
        let badge = cx.try_global::<ActivePaneDrag>()?.0.upgrade()?;
        Some(&badge.read(cx).drag)
    }

    pub(super) fn is_over(&self, window: &Window) -> bool {
        self.hover.window.get() == Some(window.window_handle().window_id())
    }

    pub(super) fn track_window(event: &DragMoveEvent<Self>, window: &mut Window, cx: &mut App) {
        let drag = event.drag(cx);
        if Bounds::new(Point::default(), window.viewport_size()).contains(&event.event.position) {
            drag.hover
                .window
                .set(Some(window.window_handle().window_id()));
        } else if drag.is_over(window) {
            drag.hover.window.set(None);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Zone {
    Center,
    Edge(Direction),
}

impl Zone {
    fn at(bounds: Bounds<Pixels>, pointer: Point<Pixels>, same_tab: bool) -> Option<Self> {
        if !bounds.contains(&pointer) || bounds.size.width <= px(0.) || bounds.size.height <= px(0.)
        {
            return None;
        }
        let x = (pointer.x - bounds.origin.x) / bounds.size.width;
        let y = (pointer.y - bounds.origin.y) / bounds.size.height;
        let (distance, direction) = [
            (x, Direction::Left),
            (1. - x, Direction::Right),
            (y, Direction::Up),
            (1. - y, Direction::Down),
        ]
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))?;
        Some(if same_tab && distance >= 0.25 {
            Self::Center
        } else {
            Self::Edge(direction)
        })
    }

    fn highlight(self, mut bounds: Bounds<Pixels>) -> Bounds<Pixels> {
        match self {
            Self::Center => {}
            Self::Edge(direction @ (Direction::Left | Direction::Right)) => {
                bounds.size.width *= 0.5;
                if direction == Direction::Right {
                    bounds.origin.x += bounds.size.width;
                }
            }
            Self::Edge(direction) => {
                bounds.size.height *= 0.5;
                if direction == Direction::Down {
                    bounds.origin.y += bounds.size.height;
                }
            }
        }
        bounds
    }
}

impl WorkspaceUi {
    fn tiled_pane_tab(&self, block: &str) -> Option<&WorkspaceWindow> {
        let tab = self.tab()?;
        (!self.connection.identity.read_only
            && self.connection.session.commands.is_some()
            && tab.zoomed_block_id.is_none()
            && tab.layers.iter().any(|layer| {
                layer.kind == "tiled" && layer.blocks.iter().any(|b| b.block_id == block)
            }))
        .then_some(tab)
    }

    pub(super) fn draggable_pane_header(
        &self,
        header: Div,
        block: &str,
        title: &str,
    ) -> Stateful<Div> {
        let header = header.id("pane-header");
        let Some(tab) = self.tiled_pane_tab(block) else {
            return header;
        };
        let Some(view) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
        else {
            return header;
        };
        let drag = PaneDrag {
            socket: self.connection.identity.socket.clone(),
            session: view.session_id.clone(),
            window: tab.window_id.clone(),
            block: block.to_owned(),
            title: title.to_owned(),
            hover: Default::default(),
        };
        header
            .cursor_grab()
            .on_drag(drag, |drag, offset, window, cx| {
                drag.hover
                    .window
                    .set(Some(window.window_handle().window_id()));
                window.drag_across_windows();
                let badge = cx.new(|_| Badge {
                    drag: drag.clone(),
                    offset,
                });
                cx.set_global(ActivePaneDrag(badge.downgrade()));
                badge
            })
    }

    pub(super) fn pane_drop_target(
        &self,
        card: Stateful<Div>,
        block: &str,
        accent: u32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let Some(tab) = self.tiled_pane_tab(block) else {
            return card;
        };
        let preview = PaneDrag::active(cx)
            .filter(|drag| drag.is_over(window) && self.accepts_pane_drop(drag, block))
            .map(|drag| tab.window_id == drag.window);
        let tab_preview = TabDrag::active(cx)
            .filter(|drag| {
                self.tab_merge_target(&drag.session, &drag.windows)
                    .is_some()
            })
            .is_some();
        let destination = tab.window_id.clone();
        let anchor = block.to_owned();
        let target_bounds = Rc::new(Cell::new(None));
        let measured = target_bounds.clone();
        let merge_anchor = anchor.clone();
        let merge_tab = destination.clone();
        let ui = cx.weak_entity();
        card.relative()
            .child(
                canvas(
                    move |bounds, window, _| {
                        measured.set(Some(bounds));
                        (preview.is_some() || tab_preview)
                            .then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal))
                    },
                    move |bounds, hitbox, window, cx| {
                        let Some(hitbox) = hitbox else { return };
                        let merging = tab_preview
                            && TabDrag::active(cx).is_some_and(|drag| {
                                drag.merging(window)
                                    && ui.upgrade().is_some_and(|ui| {
                                        drag.local_to(ui.read(cx).connection.identity.id, window)
                                    })
                            });
                        if let Some(same_tab) = preview.or(merging.then_some(true))
                            && hitbox.is_hovered(window)
                            && let Some(zone) = Zone::at(bounds, window.mouse_position(), same_tab)
                        {
                            let rect = zone.highlight(bounds).inset(px(2.));
                            if rect.size.width > px(0.) && rect.size.height > px(0.) {
                                window.paint_quad(quad(
                                    rect,
                                    px(7.),
                                    rgba((accent << 8) | 0x35),
                                    px(2.),
                                    rgb(accent),
                                    BorderStyle::Solid,
                                ));
                            }
                        }
                        if tab_preview {
                            window.on_mouse_event(
                                move |event: &MouseUpEvent, phase: DispatchPhase, window, cx| {
                                    if !phase.capture()
                                        || event.button != MouseButton::Left
                                        || !hitbox.is_hovered(window)
                                    {
                                        return;
                                    }
                                    let Some(view) = ui.upgrade() else { return };
                                    let Some(drag) = TabDrag::active(cx)
                                        .filter(|drag| {
                                            let ui = view.read(cx);
                                            drag.local_to(ui.connection.identity.id, window)
                                                && drag.merging(window)
                                                && ui
                                                    .tab_merge_target(&drag.session, &drag.windows)
                                                    .is_some()
                                                && ui
                                                    .tiled_pane_tab(&merge_anchor)
                                                    .is_some_and(|tab| tab.window_id == merge_tab)
                                        })
                                        .cloned()
                                    else {
                                        return;
                                    };
                                    let direction = match Zone::at(bounds, event.position, true) {
                                        Some(Zone::Edge(edge)) => edge,
                                        Some(Zone::Center) => Direction::Right,
                                        None => return,
                                    };
                                    cx.stop_active_drag(window);
                                    cx.stop_propagation();
                                    view.update(cx, |ui, cx| {
                                        ui.send_tabs(
                                            drag.session,
                                            drag.windows,
                                            rex_api::workspace::TabOperation::Merge {
                                                destination: merge_tab.clone(),
                                                anchor: merge_anchor.clone(),
                                                direction,
                                            },
                                            cx,
                                        );
                                    });
                                },
                            );
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            .on_drop(cx.listener(move |ui, drag: &PaneDrag, window, cx| {
                if !ui.accepts_pane_drop(drag, &anchor)
                    || ui
                        .tiled_pane_tab(&anchor)
                        .is_none_or(|t| t.window_id != destination)
                {
                    return;
                }
                let Some(zone) = target_bounds
                    .get()
                    .and_then(|b| Zone::at(b, window.mouse_position(), drag.window == destination))
                else {
                    return;
                };
                let Some(view) = ui
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|state| state.view.as_ref())
                else {
                    return;
                };
                let edge = match zone {
                    Zone::Center => None,
                    Zone::Edge(edge) => Some(edge),
                };
                let action = if drag.session == view.session_id {
                    LayoutAction::RearrangePane {
                        session: drag.session.clone(),
                        window: drag.window.clone(),
                        target_window: destination.clone(),
                        block: drag.block.clone(),
                        anchor: anchor.clone(),
                        edge,
                    }
                } else {
                    let Some(direction) = edge else { return };
                    LayoutAction::TransferPane {
                        session: drag.session.clone(),
                        window_id: drag.window.clone(),
                        block_id: drag.block.clone(),
                        to_session: view.session_id.clone(),
                        to_window: destination.clone(),
                        placement: Some((anchor.clone(), direction)),
                    }
                };
                ui.send(WorkspaceAction::Layout(action), cx);
            }))
    }

    fn accepts_pane_drop(&self, drag: &PaneDrag, anchor: &str) -> bool {
        self.connection.identity.socket == drag.socket
            && drag.block != anchor
            && self.connection.session.state.as_ref().is_some_and(|state| {
                state.view.as_ref().is_some_and(|view| {
                    view.session_id == drag.session || state.server.supports_window_transfer()
                })
            })
    }
}
