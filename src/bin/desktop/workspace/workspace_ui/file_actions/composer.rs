use super::{Target, run_file_task};
use crate::config::preferences::Preferences;
use crate::settings::{Colors, options::terminal, text_field::TextField};
use crate::workspace::workspace_ui::{
    blend, hint, line_icon, window_controls, window_corner_radius, window_resize_handles,
};
use anyhow::Result;
use gpui::{
    App, Context, Decorations, Entity, ExternalPaths, FontWeight, KeyDownEvent, MouseButton,
    Render, TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowDecorations, WindowOptions, div, prelude::*, px, rgb, size,
};
use std::path::PathBuf;

const TITLE: &str = "Compose Input";
const TITLEBAR_HEIGHT: f32 = 36.;

pub(super) fn open(target: Target, cx: &mut App) -> Result<()> {
    let initial_size = crate::initial_window_size(size(px(540.), px(230.)), cx);
    let options = WindowOptions {
        app_id: Some("rexorz".into()),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        titlebar: Some(TitlebarOptions {
            title: Some(TITLE.into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::centered(initial_size, cx)),
        window_min_size: Some(size(px(280.), px(192.)).min(&initial_size)),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        crate::platform::desktop_presence::window_opened(window, cx);
        window.set_window_title(TITLE);
        let field = cx.new(|cx| {
            let prefs = cx.global::<Preferences>();
            let family = prefs
                .flag(terminal::COMPOSE_TERMINAL_FONT)
                .then(|| crate::terminal::grid::terminal_font(window, prefs).family);
            let field = TextField::message(family, cx);
            field.focus_handle().focus(window);
            field
        });
        cx.new(|cx| {
            cx.observe(&field, |_, _, cx| cx.notify()).detach();
            cx.observe_global_in::<Preferences>(window, |_, _, cx| cx.notify())
                .detach();
            Composer {
                target,
                field,
                background: WindowBackgroundAppearance::Transparent,
                paths: vec![],
                busy: false,
                submit_pending: false,
                error: None,
            }
        })
    })?;
    Ok(())
}

struct Composer {
    target: Target,
    field: Entity<TextField>,
    background: WindowBackgroundAppearance,
    paths: Vec<PathBuf>,
    busy: bool,
    submit_pending: bool,
    error: Option<String>,
}

impl Composer {
    fn attach(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.error = None;
        for path in paths {
            if self.paths.contains(path) {
                continue;
            }
            if self.paths.len() == 10 {
                self.error = Some("Attachment limit reached (10)".into());
                break;
            }
            self.paths.push(path.clone());
        }
        cx.notify();
    }

    fn can_send(&self, cx: &App) -> bool {
        !self.busy
            && (self.submit_pending
                || !self.paths.is_empty()
                || !self.field.read(cx).value().is_empty())
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }
        let mut text = self.field.read(cx).value().to_owned();
        self.busy = true;
        self.error = None;
        cx.notify();
        let target = self.target.clone();
        let mut paths = self.paths.clone();
        let concurrency = cx
            .global::<Preferences>()
            .value(terminal::UPLOAD_CONCURRENCY)
            .as_u64()
            .unwrap_or(4) as usize;
        let work = cx.background_spawn(async move {
            let result = run_file_task(rex_api::files::send_composed(
                &target.socket,
                &target.session,
                &target.block,
                &mut text,
                &mut paths,
                concurrency,
            ));
            (text, paths, result)
        });
        cx.spawn_in(window, async move |view, cx| {
            let (text, paths, result) = work.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.busy = false;
                view.paths = paths;
                match result {
                    Ok(()) => window.remove_window(),
                    Err(error) => {
                        view.submit_pending = text.is_empty() && view.paths.is_empty();
                        view.field.update(cx, |field, cx| {
                            field.set_value(text, cx);
                            field.focus_handle().focus(window);
                        });
                        view.error = Some(format!("{error:#}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn attach_button(
        &self,
        directories: bool,
        compact: bool,
        c: Colors,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let (id, title, label, icon) = if directories {
            (
                "compose-folder",
                "Attach Folder…",
                "Folder",
                line_icon(&[&[(1, 4), (6, 4), (8, 6), (15, 6), (15, 13), (1, 13), (1, 4)]]),
            )
        } else {
            (
                "compose-attach",
                "Attach Files…",
                "Files",
                line_icon(&[
                    &[
                        (5, 8),
                        (10, 3),
                        (12, 3),
                        (13, 4),
                        (13, 6),
                        (6, 13),
                        (3, 13),
                        (1, 11),
                        (1, 8),
                        (8, 1),
                    ],
                    &[(5, 8), (5, 9), (6, 9), (10, 5)],
                ]),
            )
        };
        div()
            .id(id)
            .h(px(32.))
            .px(px(8.))
            .rounded(px(7.))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(icon)
            .when(!compact, |b| b.child(label))
            .tooltip(move |w, cx| hint(title, w, cx))
            .when(!self.busy, |b| {
                b.cursor_pointer().hover(move |b| b.bg(rgb(c.hover)))
            })
            .on_click(cx.listener(move |view, _, window, cx| {
                if view.busy {
                    return;
                }
                let choice = cx.prompt_for_paths(gpui::PathPromptOptions {
                    files: !directories,
                    directories,
                    multiple: true,
                    prompt: Some("Attach".into()),
                });
                cx.spawn_in(window, async move |view, cx| {
                    let result = choice.await;
                    let _ = view.update_in(cx, |view, window, cx| {
                        view.field.read(cx).focus_handle().focus(window);
                        match result {
                            Ok(Ok(Some(paths))) => view.attach(&paths, cx),
                            Ok(Err(error)) => {
                                view.error = Some(error.to_string());
                                cx.notify();
                            }
                            _ => (),
                        }
                    });
                })
                .detach();
            }))
    }

    fn attachment_row(
        &self,
        i: usize,
        c: Colors,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let path = &self.paths[i];
        let full_path = path.to_string_lossy().into_owned();
        let name = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let width = window.viewport_size().width - px(12. * 2. + 8. + 8. + 26.);
        let label = cx
            .text_system()
            .line_wrapper(window.text_style().font(), px(13.))
            .truncate_line(name.into_owned().into(), width, "…", &mut Vec::new());
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(28.))
            .pl(px(8.))
            .child(
                div()
                    .id(("compose-file", i))
                    .flex_1()
                    .min_w_0()
                    .tooltip(move |w, cx| hint(full_path.clone(), w, cx))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .child(label),
            )
            .child(
                div()
                    .id(("compose-remove", i))
                    .size(px(26.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .text_color(rgb(c.muted))
                    .child(line_icon(&[&[(4, 4), (12, 12)], &[(4, 12), (12, 4)]]))
                    .tooltip(|w, cx| hint("Remove Attachment", w, cx))
                    .when(!self.busy, |b| {
                        b.cursor_pointer()
                            .hover(move |b| b.bg(rgb(c.hover)).text_color(rgb(c.text)))
                    })
                    .on_click(cx.listener(move |v, _, window, cx| {
                        if !v.busy {
                            v.paths.remove(i);
                            v.error = None;
                            v.field.read(cx).focus_handle().focus(window);
                            cx.notify();
                        }
                    })),
            )
    }
}

fn titlebar(window: &Window, c: Colors) -> gpui::Div {
    div()
        .h(px(TITLEBAR_HEIGHT))
        .flex_shrink_0()
        .flex()
        .items_center()
        .pr(px(8.))
        .child(
            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .pl(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .window_control_area(WindowControlArea::Drag)
                .on_mouse_down(MouseButton::Left, |event, window, _| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                })
                .child(TITLE),
        )
        .child(window_controls(window, c.text, c.hover))
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::appearance(window, cx);
        let prefs = cx.global::<Preferences>();
        crate::config::theme::appearance::apply_backdrop_color(window, prefs);
        let radius = window_corner_radius(window);
        let background = if radius > px(0.) {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        };
        if self.background != background {
            window.set_background_appearance(background);
            self.background = background;
        }
        let controls = matches!(window.window_decorations(), Decorations::Client { .. })
            && !window.is_fullscreen();
        let enter = prefs.value(terminal::COMPOSE_SEND) == "enter";
        let compact = window.viewport_size().width < px(390.);
        let ready = self.can_send(cx);
        let shortcut = if enter { "Enter" } else { "Ctrl+Enter" };
        div()
            .id("compose-input")
            .relative()
            .size_full()
            .overflow_hidden()
            .rounded(radius)
            .text_size(px(13.))
            .flex()
            .flex_col()
            .bg(rgb(c.background))
            .text_color(rgb(c.text))
            .capture_key_down(cx.listener(move |v, event: &KeyDownEvent, window, cx| {
                if v.busy {
                    cx.stop_propagation();
                    return;
                }
                if v.field.read(cx).is_composing() {
                    return;
                }
                let mods = event.keystroke.modifiers;
                if event.keystroke.key == "enter"
                    && !mods.shift
                    && !mods.alt
                    && !mods.platform
                    && mods.control != enter
                {
                    cx.stop_propagation();
                    v.send(window, cx);
                } else if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    window.remove_window();
                }
            }))
            .on_drop(
                cx.listener(|view, paths: &ExternalPaths, _, cx| view.attach(paths.paths(), cx)),
            )
            .when(controls, |root| root.child(titlebar(window, c)))
            .child(
                div()
                    .flex_1()
                    .min_h(px(50.))
                    .px(px(10.))
                    .pb(px(10.))
                    .when(!controls, |field| field.pt(px(10.)).min_h(px(60.)))
                    .overflow_hidden()
                    .when(!self.busy, |el| el.child(self.field.clone()))
                    .when(self.busy, |el| {
                        el.child(self.field.read(cx).value().to_owned())
                    }),
            )
            .when(!self.paths.is_empty(), |el| {
                let available = window.viewport_size().height
                    - px(if controls { TITLEBAR_HEIGHT } else { 10. });
                let rows = if available < px(182.) {
                    1.
                } else if available < px(214.) {
                    2.
                } else {
                    3.
                };
                el.child(
                    div()
                        .id("compose-attachments")
                        .min_h_0()
                        .overflow_y_scroll()
                        .max_h(px(28. * rows))
                        .px(px(12.))
                        .when(self.error.is_none(), |list| list.mb(px(6.)))
                        .children(
                            (0..self.paths.len()).map(|i| self.attachment_row(i, c, window, cx)),
                        ),
                )
            })
            .when_some(self.error.clone(), |el, error| {
                el.child(
                    div()
                        .id("compose-error")
                        .flex_shrink_0()
                        .max_h(px(42.))
                        .overflow_y_scroll()
                        .px(px(16.))
                        .pb(px(6.))
                        .text_color(rgb(0xce5046))
                        .child(error),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .gap(px(4.))
                    .border_t_1()
                    .border_color(rgb(c.line))
                    .px(px(10.))
                    .py(px(8.))
                    .child(self.attach_button(false, compact, c, cx))
                    .child(self.attach_button(true, compact, c, cx))
                    .child(div().flex_1())
                    .child(
                        div()
                            .mr(px(5.))
                            .text_size(px(11.))
                            .text_color(rgb(c.muted))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(c.line))
                            .px(px(5.))
                            .py(px(2.))
                            .child(if self.busy { "Sending…" } else { shortcut }),
                    )
                    .child(
                        div()
                            .id("compose-send")
                            .flex()
                            .items_center()
                            .justify_center()
                            .size(px(32.))
                            .rounded_full()
                            .bg(rgb(if ready { c.accent } else { c.hover }))
                            .text_color(rgb(if ready { 0xffffff } else { c.muted }))
                            .when(ready, |b| {
                                b.cursor_pointer()
                                    .hover(move |b| b.bg(rgb(blend(c.accent, 0xffffff, 0.12))))
                            })
                            .when(!self.busy, |b| {
                                b.tooltip(move |w, cx| hint(format!("Send ({shortcut})"), w, cx))
                            })
                            .child(line_icon(&[&[(2, 8), (8, 2), (14, 8)], &[(8, 2), (8, 15)]]))
                            .on_click(cx.listener(|v, _, window, cx| v.send(window, cx))),
                    ),
            )
            .children(window_resize_handles(window))
    }
}
