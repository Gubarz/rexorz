use super::*;
use crate::auxiliary;
use gpui::{App, MouseDownEvent, MouseMoveEvent, WeakEntity, WindowBounds, WindowOptions, size};
use rex_api::workspace::{ProgramStatus, WorkspaceBlock};
use rex_config::theme::blend;

#[derive(Clone)]
struct Source {
    owner: WeakEntity<WorkspaceUi>,
    window: gpui::AnyWindowHandle,
    host: HostId,
    session: String,
    tab: String,
}

struct Preview {
    source: Source,
    detached: bool,
    drag: Option<Point<Pixels>>,
    dragged: bool,
}

pub(super) fn tooltip(
    cx: &Context<WorkspaceUi>,
    host: HostId,
    session: String,
    tab: String,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + use<> {
    let owner = cx.weak_entity();
    move |window, cx| {
        let source = Source {
            owner: owner.clone(),
            window: window.window_handle(),
            host,
            session: session.clone(),
            tab: tab.clone(),
        };
        cx.new(|cx| Preview::new(source, false, cx)).into()
    }
}

impl Preview {
    fn new(source: Source, detached: bool, cx: &mut Context<Self>) -> Self {
        if let Some(ui) = source.owner.upgrade() {
            cx.observe(&ui, |_, _, cx| cx.notify()).detach();
            cx.observe_release(&ui, |_, _, cx| cx.notify()).detach();
        }
        Self {
            source,
            detached,
            drag: None,
            dragged: false,
        }
    }

    fn detach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.drag = None;
        self.dragged = true;
        let source = self.source.clone();
        let origin =
            window.bounds().origin + window.mouse_position() - gpui::point(px(40.), px(12.));
        let bounds = WindowBounds::Windowed(Bounds::new(origin, size(px(410.), px(340.))));
        cx.defer(move |cx| {
            let options = WindowOptions {
                window_bounds: Some(bounds),
                window_min_size: Some(size(px(300.), px(180.))),
                ..auxiliary::options()
            };
            if let Err(error) = cx.open_window(options, move |window, cx| {
                window.set_window_title("Rexorz Activity");
                window.start_window_move();
                cx.new(|cx| {
                    auxiliary::observe_theme(window, cx);
                    Self::new(source, true, cx)
                })
            }) {
                eprintln!("rexorz: could not open activity preview: {error:#}");
            }
        });
    }

    fn panes(&self, c: Chrome, cx: &Context<Self>) -> Vec<gpui::Stateful<gpui::Div>> {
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
        let Some(tab) = state.session_view(&self.source.session).and_then(|view| {
            view.windows
                .iter()
                .find(|tab| tab.window_id == self.source.tab)
        }) else {
            return Vec::new();
        };
        let mut panes = Vec::new();
        for block in tab.layers.iter().flat_map(|layer| &layer.blocks) {
            let progress = host
                .pane_registry
                .terminals
                .get(&block.block_id)
                .and_then(|pane| pane.read(cx).progress())
                .and_then(|p| p.percentage);
            let target = activity::Target {
                session: self.source.session.clone(),
                tab: tab.window_id.clone(),
                block: block.block_id.clone(),
            };
            let window = self.source.window;
            let host = self.source.host;
            let row = pane_details(state, block, progress, c)
                .id(gpui::SharedString::from(block.block_id.clone()))
                .cursor_pointer()
                .on_click(cx.listener(move |preview, event, _, cx| {
                    if preview.dragged && matches!(event, gpui::ClickEvent::Mouse(_)) {
                        return;
                    }
                    if let Some(handle) = window.downcast::<WorkspaceUi>() {
                        WorkspaceUi::open_other_activity(handle, host, Some(target.clone()), cx);
                    }
                }));
            panes.push(row);
        }
        panes
    }
}

const DOT_SLOT: f32 = 18.;
const HEADING_GAP: f32 = 8.;

fn preview_dot(
    color: u32,
    progress: Option<i64>,
    label: String,
    c: Chrome,
    after_progress: bool,
) -> gpui::Div {
    // The preview is itself a tooltip. Keep the label inside it without moving the row.
    let label_inset = if after_progress {
        DOT_SLOT * 2. + HEADING_GAP
    } else {
        DOT_SLOT
    };
    div()
        .group("preview-status")
        .relative()
        .size(px(DOT_SLOT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(activity::activity_dot(color, progress))
        .child(
            div()
                .absolute()
                .right(px(label_inset))
                .whitespace_nowrap()
                .text_size(px(12.))
                .text_color(rgb(c.text))
                .bg(rgb(c.panel))
                .border_1()
                .border_color(rgb(c.line))
                .rounded(px(4.))
                .shadow_sm()
                .px(px(5.))
                .invisible()
                .group_hover("preview-status", |style| style.visible())
                .child(label),
        )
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
    let records = state.pane_activity(&block.block_id);
    let progress = progress.filter(|&n| !matches!(records, [r] if r.progress == Some(n.into())));
    let status = |record: &ProgramStatus| {
        preview_dot(
            activity::status_color(&record.state, c),
            record.progress,
            activity::status_label(record, None),
            c,
            records.len() == 1 && progress.is_some(),
        )
    };
    let mut heading = div()
        .flex()
        .items_center()
        .gap(px(HEADING_GAP))
        .child(chrome::program_icon(Some(block), Some(state), c.dark, 16.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(FontWeight::SEMIBOLD)
                .child(program.to_owned()),
        )
        .children(
            progress.map(|n| preview_dot(c.accent, Some(n.into()), format!("{n}%"), c, false)),
        );
    if let [record] = records {
        heading = heading.child(status(record));
    }
    let mut row = div()
        .flex()
        .flex_col()
        .line_height(px(18.))
        .gap(px(3.))
        .px(px(14.))
        .py(px(10.))
        .child(heading);
    if !title.is_empty() && title != program {
        row = row.child(div().line_clamp(2).text_ellipsis().child(title.clone()));
    }
    if let Some(cwd) = state
        .pane_cwd_label(block)
        .filter(|path| !title.ends_with(path))
    {
        row = row.child(div().text_size(px(12.)).text_color(rgb(c.muted)).child(cwd));
    }
    let already_shown = |value: &str| {
        value.eq_ignore_ascii_case(program)
            || value.eq_ignore_ascii_case(&title)
            || title.split('·').map(str::trim).any(|part| {
                part.eq_ignore_ascii_case(value)
                    || part
                        .strip_suffix(" CLI")
                        .is_some_and(|app| app.eq_ignore_ascii_case(value))
            })
    };
    for record in records {
        let task = if record.title.is_empty() {
            &record.id
        } else {
            &record.title
        };
        let details = [record.effective_app.as_str(), task.as_str()]
            .into_iter()
            .filter(|s| !s.trim().is_empty() && !already_shown(s))
            .collect::<Vec<_>>()
            .join(" · ");
        let mut message = (!record.msg.trim().is_empty()).then(|| record.msg.clone());
        if records.len() > 1 {
            let line = if details.is_empty() {
                message.take().unwrap_or_else(|| label(&record.id, program))
            } else {
                details
            };
            row = row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().min_w_0().flex_1().child(line))
                    .child(status(record)),
            );
        } else if !details.is_empty() {
            row = row.child(details);
        }
        row = row.children(message);
    }
    row
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        let panes = self.panes(c, cx);
        let single = !self.detached && panes.len() == 1;
        let hover = rgb(blend(c.panel, c.hover, 0.55));
        let list = div()
            .id("preview-panes")
            .min_h_0()
            .overflow_y_scroll()
            .when(panes.is_empty(), |el| {
                el.child(div().p_3().child("Pane no longer available"))
            })
            .children(panes.into_iter().map(|row| {
                row.when(!single, |row| {
                    row.rounded(px(6.)).hover(move |style| style.bg(hover))
                })
            }));
        if self.detached {
            return auxiliary::frame(window, c.panel, c.text)
                .pb(px(10.))
                .child(auxiliary::titlebar(window, "Activity", c.text, c.hover))
                .child(list.flex_1())
                .children(window_resize_handles(window));
        }
        let view = cx.entity();
        let card = div()
            .id("activity-preview")
            .occlude()
            .flex()
            .flex_col()
            .bg(rgb(c.panel))
            .text_color(rgb(c.text))
            .text_size(px(13.))
            .w(px(340.))
            .max_h(px(360.))
            .rounded(px(10.))
            .when(single, |card| card.hover(move |style| style.bg(hover)))
            .when(!single, |card| card.p(px(4.)))
            .shadow_lg()
            .border_1()
            .border_color(rgb(c.line))
            .child(list)
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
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
                        });
                    },
                )
                .absolute(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|preview, event: &MouseDownEvent, _, _| {
                    // Keep the previous gesture's outcome through both mouse-up and click.
                    preview.dragged = false;
                    preview.drag = Some(event.position);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|preview, _, _, _| preview.drag = None),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|preview, _, _, _| preview.drag = None),
            );
        // Leave room to move across tab labels without entering the preview.
        div().pt(px(6.)).child(card)
    }
}
