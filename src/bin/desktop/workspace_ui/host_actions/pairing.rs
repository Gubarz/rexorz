use super::*;
use gpui::{App, TitlebarOptions, WindowBounds, WindowOptions, fill, point, size};
use qrcodegen::{QrCode, QrCodeEcc};

pub(super) fn open(socket: PathBuf, cx: &mut App) -> Result<()> {
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .filter_map(|w| w.downcast::<Pairing>())
        .find(|w| w.read(cx).is_ok_and(|v| v.socket == socket))
    {
        handle.update(cx, |pair, window, cx| {
            pair.refresh(cx);
            window.activate_window()
        })?;
        return Ok(());
    }
    let opts = WindowOptions {
        app_id: Some("rexorz".into()),
        titlebar: Some(TitlebarOptions {
            title: Some("Pair Device".into()),
            ..Default::default()
        }),
        window_bounds: Some(WindowBounds::centered(size(px(420.), px(445.)), cx)),
        ..Default::default()
    };
    cx.open_window(opts, |window, cx| {
        window.set_window_title("Pair Device");
        cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            let mut panel = Pairing {
                socket,
                focus,
                status: "Checking server…".into(),
                code: None,
                loading: false,
            };
            panel.refresh(cx);
            panel
        })
    })?;
    Ok(())
}

struct Pairing {
    socket: PathBuf,
    focus: FocusHandle,
    status: String,
    code: Option<QrCode>,
    loading: bool,
}

impl Pairing {
    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.code = None;
        self.status = "Checking server…".into();
        let socket = self.socket.clone();
        let task = cx.background_spawn(async move {
            let url = operations::pair(&socket)?;
            let qr = QrCode::encode_text(&url, QrCodeEcc::Medium)
                .context("Unable to encode Rex address")?;
            Ok::<_, anyhow::Error>((url, qr))
        });
        cx.spawn(async move |view, cx| {
            let result = task.await;
            let _ = view.update(cx, |v, cx| {
                v.loading = false;
                match result {
                    Ok((url, qr)) => {
                        v.status = url;
                        v.code = Some(qr)
                    }
                    Err(error) => {
                        v.status = format!("{error:#}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Pairing {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        let mut panel = div()
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                    cx.stop_propagation();
                }
            })
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(20.))
            .bg(rgb(c.background))
            .text_color(rgb(c.text))
            .text_size(px(14.));
        if let Some(code) = self.code.clone() {
            let width = code.size() + 8;
            let cell = (244 / width).max(1);
            let side = px((width * cell) as f32);
            panel = panel
                .child(
                    canvas(
                        |_, _, _| (),
                        move |b, _, window, _| {
                            window.paint_quad(fill(b, rgb(0xffffff)));
                            for y in 0..code.size() {
                                for x in 0..code.size() {
                                    if code.get_module(x, y) {
                                        let top = b.origin
                                            + point(
                                                px(((x + 4) * cell) as f32),
                                                px(((y + 4) * cell) as f32),
                                            );
                                        window.paint_quad(fill(
                                            Bounds {
                                                origin: top,
                                                size: size(px(cell as f32), px(cell as f32)),
                                            },
                                            rgb(0x000000),
                                        ));
                                    }
                                }
                            }
                        },
                    )
                    .size(side),
                )
                .child("Scan with Rex on another device on this tailnet.");
        }
        let button = |id, text| {
            div()
                .id(id)
                .cursor_pointer()
                .px(px(12.))
                .py(px(5.))
                .rounded(px(5.))
                .bg(rgb(c.panel))
                .border_1()
                .border_color(rgb(c.line))
                .hover(|button| button.bg(rgb(c.hover)))
                .child(text)
        };
        panel.child(self.status.clone()).child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    button("refresh-pairing", "Refresh")
                        .on_click(cx.listener(|panel, _, _, cx| panel.refresh(cx))),
                )
                .child(
                    button("close-pairing", "Close")
                        .on_click(|_, window, _| window.remove_window()),
                ),
        )
    }
}
