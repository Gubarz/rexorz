//! Linux grants screen capture per session and applies the user's filesystem access.
use super::*;
use gpui::{Bounds, Render, WindowBounds, WindowOptions, div, px, rgb, size};
use std::process::Command;
use zbus::{Connection, Proxy};

struct Permissions {
    focus: gpui::FocusHandle,
    facts: String,
    error: Option<String>,
}

async fn facts() -> String {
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
    format!(
        "Screen recording\n{capture}\n\nFile access\n{files}\nDesktop file picker: {chooser}\n\nSystem audio\nYour desktop's sound controls manage devices and application streams."
    )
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
        let dark = cx
            .global::<Preferences>()
            .appearance
            .is_dark(window.appearance());
        let (background, text, button) = if dark {
            (0x22242a, 0xececf0, 0x444854)
        } else {
            (0xf6f5f4, 0x242429, 0xe1e0e3)
        };
        let mut body = div()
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
            .size_full()
            .p(px(24.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .bg(rgb(background))
            .text_color(rgb(text))
            .child(div().text_xl().child("System Permissions"))
            .child(self.facts.clone());
        if let Some(message) = self.error.clone() {
            body = body.child(message);
        }
        body.child(
            div()
                .id("open-system-settings")
                .cursor_pointer()
                .p(px(7.))
                .bg(rgb(button))
                .rounded_md()
                .child("Open System Settings")
                .on_click(cx.listener(|view, _, _, cx| view.open_settings(cx))),
        )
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
    let bounds = Bounds::centered(
        window.display(cx).map(|d| d.id()),
        size(px(490.), px(375.)),
        cx,
    );
    let open = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        },
        |w, cx| {
            w.set_window_title("Rexorz System Permissions");
            window_opened(w, cx);
            let focus = cx.focus_handle();
            focus.focus(w);
            let view = cx.new(|_| Permissions {
                focus,
                facts: "Checking this desktop session…".into(),
                error: None,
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
