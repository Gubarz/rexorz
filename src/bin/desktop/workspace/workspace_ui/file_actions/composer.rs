use super::{Target, run_file_task};
use crate::config::preferences::Preferences;
use crate::settings::{Colors, list_action_button, options::terminal, text_field::TextField};
use anyhow::Result;
use gpui::{
    App, Context, Entity, ExternalPaths, KeyDownEvent, Render, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use std::path::PathBuf;

pub(super) fn open(target: Target, cx: &mut App) -> Result<()> {
    let options = WindowOptions {
        app_id: Some("rexorz".into()),
        titlebar: Some(TitlebarOptions {
            title: Some("Compose Input".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::centered(size(px(560.), px(430.)), cx)),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        window.set_window_title("Compose Input");
        let field = cx.new(|cx| {
            let mut field = TextField::text(String::new(), cx);
            field.enable_multiline(px(160.));
            let prefs = cx.global::<Preferences>();
            let family = prefs
                .flag(terminal::COMPOSE_TERMINAL_FONT)
                .then(|| crate::terminal::grid::terminal_font(window, prefs).family);
            field.set_multiline_font(family);
            field.focus_handle().focus(window);
            field
        });
        cx.new(|_| Composer {
            target,
            field,
            paths: vec![],
            busy: false,
            submit_pending: false,
            error: None,
        })
    })?;
    Ok(())
}

struct Composer {
    target: Target,
    field: Entity<TextField>,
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
                self.error = Some("A message can have up to 10 attachments".into());
                break;
            }
            self.paths.push(path.clone());
        }
        cx.notify();
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut text = self.field.read(cx).value().to_owned();
        if self.busy || (text.is_empty() && self.paths.is_empty() && !self.submit_pending) {
            return;
        }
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
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::appearance(window, cx);
        let enter = cx.global::<Preferences>().value(terminal::COMPOSE_SEND) == "enter";
        let attach_button = |id: &'static str, label: &'static str, directories: bool| {
            list_action_button(id, label, c).on_click(cx.listener(move |view, _, window, cx| {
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
                    let _ = view.update_in(cx, |view, _, cx| match result {
                        Ok(Ok(Some(paths))) => view.attach(&paths, cx),
                        Ok(Err(error)) => {
                            view.error = Some(error.to_string());
                            cx.notify();
                        }
                        _ => (),
                    });
                })
                .detach();
            }))
        };
        let attach_files = attach_button("compose-attach", "Attach Files…", false);
        let attach_folder = attach_button("compose-folder", "Attach Folder…", true);
        div()
            .id("compose-input")
            .size_full()
            .overflow_y_scroll()
            .p_4()
            .gap_2()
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
                } else if event.keystroke.key == "escape" && !v.busy {
                    cx.stop_propagation();
                    window.remove_window();
                }
            }))
            .on_drop(
                cx.listener(|view, paths: &ExternalPaths, _, cx| view.attach(paths.paths(), cx)),
            )
            .when(!self.busy, |el| el.child(self.field.clone()))
            .when(self.busy, |el| {
                el.child(self.field.read(cx).value().to_owned())
            })
            .children(self.paths.iter().enumerate().map(|(i, path)| {
                let path = path.clone();
                div()
                    .flex()
                    .gap_2()
                    .child(
                        path.file_name()
                            .unwrap_or(path.as_os_str())
                            .to_string_lossy()
                            .into_owned(),
                    )
                    .child(
                        list_action_button(format!("compose-remove-{i}"), "Remove", c).on_click(
                            cx.listener(move |v, _, _, cx| {
                                if !v.busy {
                                    v.paths.retain(|p| p != &path);
                                    cx.notify();
                                }
                            }),
                        ),
                    )
            }))
            .children(self.error.clone())
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(attach_files)
                    .child(attach_folder)
                    .child(
                        list_action_button(
                            "compose-send",
                            if self.busy {
                                "Sending…"
                            } else if enter {
                                "Send (Enter)"
                            } else {
                                "Send (Ctrl+Enter)"
                            },
                            c,
                        )
                        .on_click(cx.listener(|v, _, window, cx| v.send(window, cx))),
                    ),
            )
    }
}
