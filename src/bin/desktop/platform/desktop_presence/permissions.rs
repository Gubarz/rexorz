//! Linux grants screen capture per session and applies the user's filesystem access.
use super::*;
use crate::{
    auxiliary,
    settings::{Colors, list_action_button},
    workspace::workspace_ui::window_resize_handles,
};
use gpui::{Bounds, FontWeight, Render, WindowBounds, WindowOptions, div, px, rgb, size};
use std::process::Command;
use zbus::{Connection, Proxy};

struct Permissions {
    focus: gpui::FocusHandle,
    facts: Vec<(&'static str, String)>,
    error: Option<String>,
}

async fn facts() -> Vec<(&'static str, String)> {
    let bus = Connection::session().await.ok();
    let available = async |name: &str| {
        let Some(bus) = &bus else { return false };
        let Ok(proxy) = Proxy::new(
            bus,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            name,
        )
        .await
        else {
            return false;
        };
        proxy.get_property::<u32>("version").await.is_ok()
    };
    let capture = if available("org.freedesktop.portal.ScreenCast").await {
        "Available. Your desktop asks which screen or window to share when an app requests capture."
    } else {
        "The screen capture portal is unavailable in this desktop session."
    };
    let files = if std::path::Path::new("/.flatpak-info").exists() {
        "This sandbox uses the desktop file picker to grant access to selected files."
    } else {
        "Rexorz runs as your Linux account and can read files permitted to that account."
    };
    let chooser = if available("org.freedesktop.portal.FileChooser").await {
        "Available"
    } else {
        "Unavailable"
    };
    vec![
        ("Screen recording", capture.into()),
        (
            "File access",
            format!("{files}\nDesktop file picker: {chooser}"),
        ),
        (
            "System audio",
            "Your desktop's sound controls manage devices and application streams.".into(),
        ),
    ]
}

fn system_settings() -> std::io::Result<()> {
    let session = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let gnome = ("gnome-control-center", Some("privacy"));
    let kde = ("systemsettings", None);
    let programs = if session.contains("kde") {
        [kde, gnome]
    } else {
        [gnome, kde]
    };
    let mut error = std::io::Error::new(
        std::io::ErrorKind::NotFound,
        "No Linux settings application was found",
    );
    for (cmd, arg) in programs {
        match Command::new(cmd).args(arg).spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(());
            }
            Err(e) => error = e,
        }
    }
    Err(error)
}

impl Permissions {
    fn open_settings(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = system_settings() {
            self.error = Some(format!("Could not open system settings: {error}"));
            cx.notify();
        }
    }
}

impl Render for Permissions {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::appearance(window, cx);
        auxiliary::frame(window, c.background, c.text)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                match event.keystroke.key.as_str() {
                    "enter" | "return" => view.open_settings(cx),
                    "escape" => window.remove_window(),
                    "w" if event.keystroke.modifiers.platform => window.remove_window(),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(auxiliary::titlebar(
                window,
                "System Permissions",
                c.text,
                c.hover,
            ))
            .child(
                div()
                    .id("permission-details")
                    .flex_1()
                    .min_h_0()
                    .mx(px(10.))
                    .overflow_y_scroll()
                    .rounded(px(9.))
                    .border_1()
                    .border_color(rgb(c.line))
                    .bg(rgb(c.field))
                    .when(self.facts.is_empty(), |panel| {
                        panel.child(div().p(px(14.)).child("Checking this desktop session…"))
                    })
                    .children(
                        self.facts
                            .iter()
                            .enumerate()
                            .map(|(index, (name, detail))| {
                                div()
                                    .mx(px(14.))
                                    .py(px(10.))
                                    .when(index > 0, |row| {
                                        row.border_t_1().border_color(rgb(c.line))
                                    })
                                    .child(div().font_weight(FontWeight::SEMIBOLD).child(*name))
                                    .child(
                                        div()
                                            .mt(px(3.))
                                            .line_height(px(19.))
                                            .text_color(rgb(c.muted))
                                            .child(detail.clone()),
                                    )
                            }),
                    )
                    .when_some(self.error.as_ref(), |panel, message| {
                        panel.child(div().p(px(14.)).child(message.clone()))
                    }),
            )
            .child(
                div().flex().flex_shrink_0().justify_end().p(px(10.)).child(
                    list_action_button("open-system-settings", "Open System Settings", c)
                        .on_click(cx.listener(|view, _, _, cx| view.open_settings(cx))),
                ),
            )
            .children(window_resize_handles(window))
    }
}

pub(super) fn show(window: &mut Window, cx: &mut App) {
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .find_map(|h| h.downcast::<Permissions>())
    {
        let _ = handle.update(cx, |_, w, _| w.activate_window());
        return;
    }
    let initial = crate::initial_window_size(size(px(490.), px(390.)), cx);
    let bounds = Bounds::centered(window.display(cx).map(|d| d.id()), initial, cx);
    let open = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(300.), px(204.)).min(&initial)),
            ..auxiliary::options()
        },
        |w, cx| {
            w.set_window_title("Rexorz System Permissions");
            window_opened(w, cx);
            let focus = cx.focus_handle();
            focus.focus(w);
            let view = cx.new(|cx| {
                auxiliary::observe_theme(w, cx);
                Permissions {
                    focus,
                    facts: Vec::new(),
                    error: None,
                }
            });
            let task = cx.background_spawn(facts());
            cx.spawn({
                let view = view.downgrade();
                async move |cx| {
                    let result = task.await;
                    let _ = view.update(cx, |v, cx| {
                        v.facts = result;
                        cx.notify()
                    });
                }
            })
            .detach();
            view
        },
    );
    if let Err(e) = open {
        eprintln!("rexorz permissions: {e:#}");
    }
}
