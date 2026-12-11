use super::*;
use gpui::{App, MouseDownEvent, MouseMoveEvent, WeakEntity, WindowBounds, WindowOptions, size};
use rex_api::workspace::WorkspaceBlock;

#[derive(Clone)]
pub(super) enum Target {
    Tab(String, String),
    Pane(String),
}

#[derive(Clone)]
struct Source {
    owner: WeakEntity<WorkspaceUi>,
    window: gpui::AnyWindowHandle,
    host: HostId,
    target: Target,
}

struct Preview {
    source: Source,
    detached: bool,
    drag: Option<Point<Pixels>>,
}

pub(super) fn tooltip(
    cx: &Context<WorkspaceUi>,
    host: HostId,
    target: Target,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + use<> {
    let owner = cx.weak_entity();
    move |window, cx| {
        let source = Source {
            owner: owner.clone(),
            window: window.window_handle(),
            host,
            target: target.clone(),
        };
        cx.new(|cx| Preview::new(source, false, cx)).into()
    }
}

impl Preview {
    fn new(source: Source, detached: bool, cx: &mut Context<Self>) -> Self {
        if let Some(ui) = source.owner.upgrade() {
            cx.observe(&ui, |_, _, cx| cx.notify()).detach();
            cx.observe_release(&ui, |_, _, cx| cx.notify()).detach();
            // A hover-only header must stay mounted while its tooltip covers the pane.
            if !detached && let Target::Pane(id) = &source.target {
                ui.update(cx, |ui, _| ui.appearance.preview_header = Some(id.clone()));
                let id = id.clone();
                cx.on_release(move |preview, cx| {
                    let _ = preview.source.owner.update(cx, |ui, cx| {
                        if ui.appearance.preview_header.as_ref() == Some(&id) {
                            ui.appearance.preview_header = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
        Self {
            source,
            detached,
            drag: None,
        }
    }

    fn detach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dragging = self.drag.take().is_some();
        let source = self.source.clone();
        let bounds = if dragging {
            let origin =
                window.bounds().origin + window.mouse_position() - gpui::point(px(40.), px(12.));
            WindowBounds::Windowed(Bounds::new(origin, size(px(410.), px(340.))))
        } else {
            WindowBounds::centered(size(px(410.), px(340.)), cx)
        };
        cx.defer(move |cx| {
            let options = WindowOptions {
                window_bounds: Some(bounds),
                ..Default::default()
            };
            if let Err(error) = cx.open_window(options, move |window, cx| {
                window.set_window_title("Rexorz Activity");
                if dragging {
                    window.start_window_move();
                }
                cx.new(|cx| Self::new(source, true, cx))
            }) {
                eprintln!("rexorz: could not open activity preview: {error:#}");
            }
        });
    }

    fn panes(&self, c: Chrome, cx: &App) -> Vec<gpui::AnyElement> {
        let Some(ui) = self.source.owner.upgrade() else {
            return Vec::new();
        };
        let Some(host) = ui
            .read(cx)
            .host_connections()
            .find(|h| h.identity.id == self.source.host)
        else {
            return Vec::new();
        };
        let Some(state) = &host.session.state else {
            return Vec::new();
        };
        let mut panes = Vec::new();
        for session in &state.sessions {
            let Some(view) = state.session_view(&session.session_id) else {
                continue;
            };
            for tab in &view.windows {
                for block in tab.layers.iter().flat_map(|layer| &layer.blocks) {
                    let include = match &self.source.target {
                        Target::Tab(s, id) => s == &session.session_id && id == &tab.window_id,
                        Target::Pane(id) => id == &block.block_id,
                    };
                    if include {
                        let progress = host
                            .pane_registry
                            .terminals
                            .get(&block.block_id)
                            .and_then(|pane| pane.read(cx).progress())
                            .and_then(|p| p.percentage);
                        let target = activity::Target {
                            session: session.session_id.clone(),
                            tab: tab.window_id.clone(),
                            block: block.block_id.clone(),
                        };
                        let window = self.source.window;
                        let host = self.source.host;
                        let row = pane_details(state, block, progress, c)
                            .id(gpui::SharedString::from(block.block_id.clone()))
                            .cursor_pointer()
                            .hover(move |style| style.bg(rgb(c.hover)))
                            .on_click(move |_, _, cx| {
                                if let Some(handle) = window.downcast::<WorkspaceUi>() {
                                    WorkspaceUi::open_other_activity(
                                        handle,
                                        host,
                                        Some(target.clone()),
                                        cx,
                                    );
                                }
                            });
                        panes.push(row.into_any_element());
                    }
                }
            }
        }
        panes
    }
}

fn pane_details(
    state: &WorkspaceState,
    block: &WorkspaceBlock,
    progress: Option<u8>,
    c: Chrome,
) -> gpui::Div {
    let title = state.pane_title(block);
    let program = state
        .pane_program(block)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| if title.is_empty() { "Terminal" } else { &title });
    let mut row = div()
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(rgb(c.line))
        .child(
            div()
                .flex()
                .justify_between()
                .font_weight(FontWeight::SEMIBOLD)
                .child(div().truncate().child(program.to_owned()))
                .children(progress.map(|n| format!("{n}%"))),
        );
    if !title.is_empty() && title != program {
        row = row.child(div().text_color(rgb(c.muted)).truncate().child(title));
    }
    if let Some(cwd) = state.pane_cwd_label(block) {
        row = row.child(div().text_color(rgb(c.muted)).child(cwd));
    }
    for record in state.pane_activity(&block.block_id) {
        let mut parts: Vec<_> = [&record.effective_app, &record.title, &record.state]
            .into_iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect();
        if !record.id.is_empty() && record.title.is_empty() {
            parts.insert(0, record.id.clone());
        }
        if let Some(progress) = record.progress {
            parts.push(format!("{progress}%"));
        }
        row = row.child(
            div()
                .text_color(rgb(activity::status_color(&record.state, c)))
                .child(parts.join(" · ")),
        );
        if !record.msg.is_empty() {
            row = row.child(record.msg.clone());
        }
    }
    row
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        let panes = self.panes(c, cx);
        let mut header = div()
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .justify_between()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Activity"));
        if !self.detached {
            let view = cx.entity();
            header = header
                .cursor_move()
                .child(
                    canvas(
                        |_, _, _| (),
                        move |_, (), window, _| {
                            window.on_mouse_event(
                                move |event: &MouseMoveEvent, phase, window, cx| {
                                    if phase.capture()
                                        && event.dragging()
                                        && view
                                            .read(cx)
                                            .drag
                                            .is_some_and(|p| (event.position - p).magnitude() > 6.)
                                    {
                                        view.update(cx, |preview, cx| preview.detach(window, cx));
                                        cx.stop_propagation();
                                    }
                                },
                            );
                        },
                    )
                    .absolute(),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|preview, event: &MouseDownEvent, _, _| {
                        preview.drag = Some(event.position)
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|preview, _, _, _| preview.drag = None),
                )
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|preview, _, _, _| preview.drag = None),
                )
                .child(
                    div()
                        .id("detach-preview")
                        .cursor_pointer()
                        .text_color(rgb(c.accent))
                        .hover(move |style| style.text_color(rgb(c.text)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|preview, _, window, cx| preview.detach(window, cx)))
                        .child("Open in Window"),
                );
        }
        let card = div()
            .occlude()
            .flex()
            .flex_col()
            .bg(rgb(c.panel))
            .text_color(rgb(c.text))
            .text_size(px(13.))
            .when(self.detached, |el| el.size_full())
            .when(!self.detached, |el| {
                el.w(px(340.))
                    .max_h(px(360.))
                    .rounded_lg()
                    .shadow_lg()
                    .border_1()
                    .border_color(rgb(c.line))
            })
            .child(header.flex_shrink_0())
            .child(
                div()
                    .id("preview-panes")
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(panes.is_empty(), |el| {
                        el.child(div().p_3().child("Pane no longer available"))
                    })
                    .children(panes),
            );
        if !self.detached && matches!(self.source.target, Target::Tab(..)) {
            // GPUI anchors at the pointer. Leave adjacent tabs visible and clickable.
            div().pt(px(chrome::TAB_HEIGHT)).child(card)
        } else {
            card
        }
    }
}
