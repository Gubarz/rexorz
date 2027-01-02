//! Reorder tabs and transfer panes using the tab strip or sidebar.
use super::pane_drag::PaneDrag;
use super::*;
use gpui::{App, DispatchPhase, Div, Global, MouseUpEvent, Stateful, Task, WeakEntity, WindowId};
use rex_api::workspace::{LayoutAction, TabOperation};
use std::{
    cell::{Cell, OnceCell, RefCell},
    rc::Rc,
    time::Duration,
};

#[derive(Default)]
pub(super) struct PaneDragHover {
    pub(super) origin: Cell<Option<WindowId>>,
    pub(super) window: Cell<Option<WindowId>>,
    pending: RefCell<Option<PendingPaneHover>>,
}

#[derive(Clone, PartialEq)]
enum PaneHoverTarget {
    Tab {
        destination: (String, String),
        vertical: bool,
    },
    ShowSidebar,
}

struct PendingPaneHover {
    window: WindowId,
    target: PaneHoverTarget,
    _timer: Task<()>,
}

#[derive(Clone, Copy)]
struct TabDragOrigin {
    window: WindowId,
    bounds: Bounds<Pixels>,
    merge: bool,
}

#[derive(Default)]
struct TabDragGeometry {
    bounds: Cell<Option<Bounds<Pixels>>>,
    origin: Cell<Option<TabDragOrigin>>,
}

#[derive(Clone)]
pub(super) struct TabDrag {
    pub(super) session: String,
    pub(super) windows: Vec<String>,
    id: String,
    title: String,
    geometry: Rc<TabDragGeometry>,
    vertical: bool,
    host: HostId,
}

struct ActiveTabDrag(WeakEntity<TabDrag>);
impl Global for ActiveTabDrag {}

// GPUI stores the drop payload at render time, before a drag has started.
type TabPayload = OnceCell<TabDrag>;

const DETACH_MARGIN: Pixels = px(30.);

fn outside_window(position: Point<Pixels>, viewport: gpui::Size<Pixels>) -> bool {
    !Bounds::new(Point::default(), viewport)
        .dilate(DETACH_MARGIN)
        .contains(&position)
}

impl TabDrag {
    pub(super) fn local_to(&self, host: HostId, window: &Window) -> bool {
        self.host == host
            && self
                .geometry
                .origin
                .get()
                .is_some_and(|origin| origin.window == window.window_handle().window_id())
    }

    pub(super) fn merging(&self, window: &Window) -> bool {
        self.geometry
            .origin
            .get()
            .is_some_and(|origin| origin.merge)
            || window.modifiers().platform
    }

    pub(super) fn active(cx: &App) -> Option<&Self> {
        if !cx.has_active_drag() {
            return None;
        }
        let view = cx.try_global::<ActiveTabDrag>()?.0.upgrade()?;
        Some(view.read(cx))
    }

    fn released_away_from_strip(&self, position: Point<Pixels>, window: &Window) -> bool {
        let Some(origin) = self.geometry.origin.get() else {
            return false;
        };
        if window.window_handle().window_id() != origin.window {
            return false;
        }
        let bounds = origin.bounds;
        let margin = DETACH_MARGIN;
        if outside_window(position, window.viewport_size()) {
            return true;
        }
        if self.vertical {
            position.x < bounds.left() - margin || position.x > bounds.right() + margin
        } else {
            position.y < bounds.top() - margin || position.y > bounds.bottom() + margin
        }
    }
}

impl Render for TabDrag {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        div()
            .rounded_full()
            .px_2()
            .py_1()
            .bg(rgb(c.selected))
            .text_color(rgb(c.text))
            .text_size(px(13.))
            .shadow_sm()
            .child(self.title.clone())
    }
}

#[derive(Clone)]
pub(super) struct SessionDrag {
    id: String,
    title: String,
    origin: WindowId,
}

impl Render for SessionDrag {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_label(self.title.clone(), Chrome::appearance(window, cx))
    }
}

pub(super) fn drag_label(title: String, c: Chrome) -> impl IntoElement {
    div()
        .rounded(px(5.))
        .px_2()
        .py_1()
        .bg(rgb(c.selected))
        .text_color(rgb(c.text))
        .text_size(px(13.))
        .shadow_sm()
        .child(title)
}

impl WorkspaceUi {
    pub(super) fn drop_session_before(
        &mut self,
        drag: &SessionDrag,
        before_session_id: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if drag.origin != window.window_handle().window_id()
            || before_session_id.as_ref() == Some(&drag.id)
            || self.connection.session.state.as_ref().is_none_or(|state| {
                !state
                    .sessions
                    .iter()
                    .any(|session| session.session_id == drag.id)
            })
        {
            return;
        }
        self.send(
            WorkspaceAction::MoveSession {
                session_id: drag.id.clone(),
                before_session_id,
            },
            cx,
        );
    }

    pub(super) fn draggable_session(
        &self,
        row: Stateful<Div>,
        id: &str,
        title: &str,
        origin: WindowId,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if self.connection.identity.read_only
            || self.connection.session.commands.is_none()
            || !self.role.is_workspace()
            || self
                .connection
                .session
                .state
                .as_ref()
                .is_none_or(|state| state.sessions.len() < 2)
        {
            return row;
        }
        let id = id.to_owned();
        let drag = SessionDrag {
            id: id.clone(),
            title: title.into(),
            origin,
        };
        let center = Rc::new(Cell::new(None));
        let measure = center.clone();
        row.relative()
            .child(
                canvas(
                    move |bounds, _, _| measure.set(Some(bounds.center().y)),
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .on_drag(drag, |session, _, _, cx| cx.new(|_| session.clone()))
            .drag_over::<SessionDrag>(|row, _, window, cx| {
                row.bg(rgb(Chrome::appearance(window, cx).hover))
            })
            .on_drop(cx.listener(move |ui, drag: &SessionDrag, window, cx| {
                if drag.id == id || drag.origin != window.window_handle().window_id() {
                    return;
                }
                let (Some(state), Some(center)) = (&ui.connection.session.state, center.get())
                else {
                    return;
                };
                let Some(index) = state
                    .sessions
                    .iter()
                    .position(|session| session.session_id == id)
                else {
                    return;
                };
                if !state
                    .sessions
                    .iter()
                    .any(|session| session.session_id == drag.id)
                {
                    return;
                }
                let after = window.mouse_position().y >= center;
                let before_session_id = state
                    .sessions
                    .get(index + usize::from(after))
                    .map(|session| session.session_id.clone());
                if before_session_id.as_ref() != Some(&drag.id) {
                    ui.send(
                        WorkspaceAction::MoveSession {
                            session_id: drag.id.clone(),
                            before_session_id,
                        },
                        cx,
                    );
                }
            }))
    }

    pub(super) fn track_tab_detach(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let view = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                window.on_mouse_event(
                    move |event: &MouseUpEvent, phase: DispatchPhase, window, cx| {
                        if !phase.capture() || event.button != MouseButton::Left {
                            return;
                        }
                        if let Some(drag) = PaneDrag::active(cx) {
                            if drag.hover.origin.get() == Some(window.window_handle().window_id())
                                && outside_window(event.position, window.viewport_size())
                            {
                                let drag = drag.clone();
                                cx.stop_active_drag(window);
                                cx.stop_propagation();
                                view.update(cx, |ui, cx| ui.tear_out_pane(drag, cx));
                            }
                            return;
                        }
                        let Some(drag) = TabDrag::active(cx)
                            .filter(|drag| {
                                drag.windows.len() == 1
                                    && !drag.merging(window)
                                    && drag.local_to(view.read(cx).connection.identity.id, window)
                            })
                            .filter(|drag| drag.released_away_from_strip(event.position, window))
                            .cloned()
                        else {
                            return;
                        };
                        let same_session = view
                            .read(cx)
                            .connection
                            .session
                            .state
                            .as_ref()
                            .and_then(|state| state.view.as_ref())
                            .is_some_and(|current| current.session_id == drag.session);
                        if !same_session {
                            return;
                        }
                        cx.stop_active_drag(window);
                        cx.stop_propagation();
                        view.update(cx, |ui, cx| ui.detach_tab_by_id(&drag.id, window, cx));
                    },
                );
            },
        )
        .absolute()
        .inset_0()
        .into_any_element()
    }

    fn accepts_pane_tab_drop(
        &self,
        drag: &PaneDrag,
        destination: Option<&(String, String)>,
    ) -> bool {
        if self.connection.identity.read_only
            || self.connection.session.commands.is_none()
            || self.connection.identity.socket != drag.socket
        {
            return false;
        }
        let Some(state) = self.connection.session.state.as_ref() else {
            return false;
        };
        let Some(source) = state
            .session_view(&drag.session)
            .and_then(|view| view.windows.iter().find(|tab| tab.window_id == drag.window))
        else {
            return false;
        };
        if !source.layers.iter().any(|layer| {
            layer.kind == "tiled" && layer.blocks.iter().any(|pane| pane.block_id == drag.block)
        }) {
            return false;
        }
        match destination {
            Some((session, id)) => {
                id != &drag.window
                    && (session == &drag.session || state.server.supports_window_transfer())
                    && state
                        .session_view(session)
                        .is_some_and(|view| view.windows.iter().any(|tab| &tab.window_id == id))
            }
            // A single-pane tab is already a standalone tab.
            None => {
                state
                    .view
                    .as_ref()
                    .is_some_and(|view| view.session_id == drag.session)
                    && source
                        .layers
                        .iter()
                        .map(|layer| layer.blocks.len())
                        .sum::<usize>()
                        > 1
            }
        }
    }

    fn accepts_pane_hover(&self, target: &PaneHoverTarget, drag: &PaneDrag) -> bool {
        if self.picker.is_some() || self.prompt.is_some() {
            return false;
        }
        match target {
            PaneHoverTarget::Tab { destination, .. } => {
                self.tab().is_none_or(|tab| tab.window_id != destination.1)
                    && !self
                        .connection
                        .pane_registry
                        .detached
                        .contains_key(&destination.1)
                    && self.accepts_pane_tab_drop(drag, Some(destination))
            }
            PaneHoverTarget::ShowSidebar => {
                !self.appearance.sidebar.visible()
                    && !self.connection.identity.read_only
                    && self.role.is_workspace()
                    && self.connection.identity.socket == drag.socket
                    && self.connection.session.commands.is_some()
            }
        }
    }

    fn spring_pane_target(
        &self,
        target: PaneHoverTarget,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = PaneDrag::active(cx) else {
            return;
        };
        let window_id = window.window_handle().window_id();
        let gesture = drag.hover.clone();
        let mut hover = gesture.pending.borrow_mut();
        let already_pending = hover
            .as_ref()
            .is_some_and(|entry| entry.window == window_id && entry.target == target);
        if !drag.is_over(window) || !bounds.contains(&window.mouse_position()) {
            if already_pending {
                hover.take();
            }
            return;
        }
        if already_pending || !self.accepts_pane_hover(&target, drag) {
            return;
        }
        let active_gesture = Rc::downgrade(&gesture);
        let action = target.clone();
        let timer = cx.background_executor().timer(Duration::from_millis(500));
        let task = cx.spawn_in(window, async move |view, cx| {
            timer.await;
            let _ = view.update_in(cx, |ui, window, cx| {
                if bounds.contains(&window.mouse_position())
                    && PaneDrag::active(cx).is_some_and(|drag| {
                        drag.is_over(window)
                            && active_gesture.ptr_eq(&Rc::downgrade(&drag.hover))
                            && ui.accepts_pane_hover(&action, drag)
                    })
                {
                    match action {
                        PaneHoverTarget::Tab {
                            destination: (session, tab),
                            ..
                        } => {
                            ui.open_activity_target(
                                activity::Target::tab(session, tab),
                                &mut Caller::Local,
                                window,
                                cx,
                            );
                        }
                        PaneHoverTarget::ShowSidebar => ui.open_sidebar_for_pane_drop(cx),
                    }
                }
            });
        });
        *hover = Some(PendingPaneHover {
            window: window_id,
            target,
            _timer: task,
        });
    }

    fn pane_hover_target(
        &self,
        button: Stateful<Div>,
        target: PaneHoverTarget,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if PaneDrag::active(cx).is_none() {
            return button;
        }
        let view = cx.weak_entity();
        button.relative().child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    let bounds = bounds.intersect(&window.content_mask().bounds);
                    let Some(drag) = PaneDrag::active(cx) else {
                        return;
                    };
                    let window_id = window.window_handle().window_id();
                    let inside = drag.is_over(window) && bounds.contains(&window.mouse_position());
                    let pending =
                        drag.hover.pending.borrow().as_ref().is_some_and(|entry| {
                            entry.window == window_id && entry.target == target
                        });
                    if inside != pending {
                        window.defer(cx, move |window, cx| {
                            let _ = view.update(cx, |ui, cx| {
                                ui.spring_pane_target(target, bounds, window, cx);
                            });
                        });
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
    }

    pub(super) fn pane_sidebar_hover_target(
        &self,
        button: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.pane_hover_target(button, PaneHoverTarget::ShowSidebar, cx)
    }

    pub(super) fn pane_tab_drop_target(
        &self,
        button: Stateful<Div>,
        destination: Option<(String, String)>,
        vertical: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let ui = cx.weak_entity();
        let preview = destination.clone();
        // A quick drop can finish before GPUI paints its first drag frame.
        button
            .drag_over::<PaneDrag>(move |s, drag, window, cx| {
                if !drag.is_over(window)
                    || !ui
                        .upgrade()
                        .is_some_and(|ui| ui.read(cx).accepts_pane_tab_drop(drag, preview.as_ref()))
                {
                    return s;
                }
                let colors = Chrome::appearance(window, cx);
                s.bg(rgb(colors.selected)).text_color(rgb(colors.text))
            })
            .when_some(destination.clone(), |button, destination| {
                self.pane_hover_target(
                    button,
                    PaneHoverTarget::Tab {
                        destination,
                        vertical,
                    },
                    cx,
                )
            })
            .on_drop(cx.listener(move |ui, drag: &PaneDrag, _, cx| {
                drag.hover.pending.borrow_mut().take();
                if ui.accepts_pane_tab_drop(drag, destination.as_ref()) {
                    let action = match &destination {
                        Some((session, tab)) => LayoutAction::TransferPane {
                            session: drag.session.clone(),
                            window_id: drag.window.clone(),
                            block_id: drag.block.clone(),
                            to_session: session.clone(),
                            to_window: tab.clone(),
                            placement: None,
                        },
                        None => LayoutAction::MovePane {
                            window_id: drag.window.clone(),
                            block_id: drag.block.clone(),
                            destination: None,
                        },
                    };
                    ui.send(WorkspaceAction::Layout(action), cx);
                }
            }))
    }

    fn accepts_tab_transfer(&self, drag: &TabDrag, session: &str, window: &Window) -> bool {
        drag.session != session
            && !drag.merging(window)
            && drag.local_to(self.connection.identity.id, window)
            && self.connection.session.state.as_ref().is_some_and(|state| {
                state
                    .sessions
                    .iter()
                    .any(|target| target.session_id == session)
            })
            && drag
                .windows
                .iter()
                .all(|tab| self.can_transfer_tab(&drag.session, tab))
    }

    fn transfer_dropped_tabs(&mut self, drag: &TabDrag, session: &str, cx: &mut Context<Self>) {
        self.send_tabs(
            drag.session.clone(),
            drag.windows.clone(),
            TabOperation::Transfer {
                to: session.to_owned(),
            },
            None,
            cx,
        );
    }

    pub(super) fn tab_session_drop_target(
        &self,
        row: Stateful<Div>,
        session: &str,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let session = session.to_owned();
        let target = session.clone();
        let view = cx.weak_entity();
        row.drag_over::<TabPayload>(move |row, payload, window, cx| {
            if let Some(drag) = payload.get()
                && view
                    .upgrade()
                    .is_some_and(|view| view.read(cx).accepts_tab_transfer(drag, &target, window))
            {
                row.bg(rgb(Chrome::appearance(window, cx).selected))
            } else {
                row
            }
        })
        .on_drop(cx.listener(move |ui, payload: &TabPayload, window, cx| {
            if let Some(drag) = payload.get()
                && ui.accepts_tab_transfer(drag, &session, window)
            {
                ui.transfer_dropped_tabs(drag, &session, cx);
            }
        }))
    }

    pub(super) fn draggable_tab(
        &self,
        pill: Stateful<Div>,
        session: &str,
        tab: &WorkspaceWindow,
        name: &str,
        vertical: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        if self.connection.identity.read_only {
            return pill;
        }
        let target = tab.window_id.clone();
        let pill = self.pane_tab_drop_target(
            pill,
            Some((session.to_owned(), target.clone())),
            vertical,
            cx,
        );
        if !self.role.is_workspace() || self.connection.pane_registry.detached.contains_key(&target)
        {
            return pill;
        }
        let geometry = Rc::new(TabDragGeometry::default());
        let owner = cx.weak_entity();
        let drag = TabDrag {
            session: session.to_owned(),
            windows: Vec::new(),
            id: target.clone(),
            title: name.into(),
            geometry: geometry.clone(),
            vertical,
            host: self.connection.identity.id,
        };
        let session = session.to_owned();
        // A drag redraws the workspace on each move. Capture the bounds from
        // this frame and compare them with the actual mouse-up position.
        let measure = geometry.clone();
        pill.relative()
            .child(
                canvas(
                    move |bounds, _, _| measure.bounds.set(Some(bounds)),
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .on_drag(
                TabPayload::new(),
                move |payload, _, window, cx: &mut App| {
                    let tab = payload.get_or_init(|| {
                        let mut tab = drag.clone();
                        tab.windows = owner.upgrade().map_or_else(
                            || vec![tab.id.clone()],
                            |owner| owner.read(cx).tab_group(&tab.session, &tab.id),
                        );
                        if tab.windows.len() > 1 {
                            tab.title = format!("{} Tabs", tab.windows.len());
                        }
                        tab.geometry
                            .origin
                            .set(tab.geometry.bounds.get().map(|bounds| TabDragOrigin {
                                window: window.window_handle().window_id(),
                                bounds,
                                merge: window.modifiers().platform,
                            }));
                        tab
                    });
                    let badge = cx.new(|_| tab.clone());
                    cx.set_global(ActiveTabDrag(badge.downgrade()));
                    badge
                },
            )
            .drag_over::<TabPayload>(|s, _, window, cx| {
                s.bg(rgb(Chrome::appearance(window, cx).hover))
            })
            .on_drop(cx.listener(move |ui, payload: &TabPayload, window, cx| {
                let Some(drag) = payload.get() else {
                    return;
                };
                if drag.session != session {
                    if ui.accepts_tab_transfer(drag, &session, window) {
                        ui.transfer_dropped_tabs(drag, &session, cx);
                    }
                    return;
                }
                let Some(view) = ui
                    .connection
                    .session
                    .state
                    .as_ref()
                    .and_then(|s| s.session_view(&session))
                else {
                    return;
                };
                if drag.windows.contains(&target)
                    || !drag.local_to(ui.connection.identity.id, window)
                {
                    return;
                }
                let Some(index) = view.windows.iter().position(|tab| tab.window_id == target)
                else {
                    return;
                };
                let Some(center) = geometry.bounds.get().map(|bounds| bounds.center()) else {
                    return;
                };
                let pointer = window.mouse_position();
                let after = if vertical {
                    pointer.y >= center.y
                } else {
                    pointer.x >= center.x
                };
                let before = view
                    .windows
                    .iter()
                    .skip(index + usize::from(after))
                    .find(|tab| !drag.windows.contains(&tab.window_id))
                    .map(|w| w.window_id.clone());
                ui.send_tabs(
                    session.clone(),
                    drag.windows.clone(),
                    TabOperation::Reorder(before),
                    None,
                    cx,
                );
            }))
    }
}
