use crate::auxiliary;
use crate::settings::{Colors, list_action_button};
use crate::workspace::workspace_ui::{run_file_task, window_resize_handles};
use anyhow::{Context as _, Result};
use gpui::{
    App, Bounds, Context, Div, FocusHandle, KeyDownEvent, Render, Window, WindowBounds,
    WindowOptions, canvas, div, fill, point, prelude::*, px, rgb, size,
};
use qrcodegen::{QrCode, QrCodeEcc};
use rex_api::workspace::pairing::{self as api, PairingAction, PairingState, PairingStatus};
use std::{path::PathBuf, time::Duration};

pub(crate) fn open(socket: PathBuf, cx: &mut App) -> Result<()> {
    let token_pairing = cx
        .global::<crate::config::preferences::Preferences>()
        .flag(crate::settings::options::hosts::SUPERLOGICAL_NETWORKING);
    open_panel(socket, token_pairing, cx)
}

pub(crate) fn open_panel(socket: PathBuf, token_pairing: bool, cx: &mut App) -> Result<()> {
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .filter_map(|window| window.downcast::<Pairing>())
        .find(|window| window.read(cx).is_ok_and(|panel| panel.socket == socket))
    {
        handle.update(cx, |panel, window, cx| {
            panel.token_pairing = token_pairing;
            panel.host_page = 0;
            window.activate_window();
            cx.notify();
        })?;
        return Ok(());
    }
    let initial = crate::initial_window_size(size(px(520.), px(640.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(initial, cx)),
        window_min_size: Some(size(px(420.), px(400.)).min(&initial)),
        ..auxiliary::options()
    };
    cx.open_window(options, |window, cx| {
        window.set_window_title("Pair Device");
        cx.new(|cx| {
            auxiliary::observe_theme(window, cx);
            cx.on_release(|panel: &mut Pairing, cx| {
                if panel.owned_until.is_some()
                    && panel.owned_until
                        == panel
                            .status
                            .as_ref()
                            .and_then(|status| status.open_until.clone())
                {
                    close_enrollment(panel.socket.clone(), cx.background_executor());
                }
            })
            .detach();
            let focus = cx.focus_handle();
            focus.focus(window);
            let mut panel = Pairing {
                socket,
                focus,
                token_pairing,
                host_page: 0,
                host_codes: Vec::new(),
                status: None,
                link: None,
                code: None,
                owned_until: None,
                error: None,
                poll_error: false,
                loading: false,
                task: None,
                poll: None,
            };
            panel.load_host_codes(cx);
            panel.request(None, cx);
            panel.poll = Some(cx.spawn(async move |panel, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if panel
                        .update(cx, |panel, cx| {
                            if panel.expire_link() {
                                cx.notify();
                            }
                            if panel.status.is_some() {
                                panel.request(None, cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
            panel
        })
    })?;
    Ok(())
}

struct Pairing {
    socket: PathBuf,
    token_pairing: bool,
    host_page: usize,
    host_codes: Vec<(String, String, QrCode)>,
    focus: FocusHandle,
    status: Option<PairingStatus>,
    link: Option<String>,
    code: Option<QrCode>,
    owned_until: Option<String>,
    error: Option<String>,
    poll_error: bool,
    loading: bool,
    task: Option<gpui::Task<()>>,
    poll: Option<gpui::Task<()>>,
}

impl Pairing {
    fn load_host_codes(&self, cx: &mut Context<Self>) {
        let local = self.socket.clone();
        let catalog = cx.global::<crate::workspace::hosts::RemoteHosts>();
        let targets: Vec<_> = catalog
            .saved
            .iter()
            .map(|host| {
                let url = host
                    .endpoints
                    .iter()
                    .find(|e| rex_client::remote::hosts::is_web_address(e))
                    .and_then(|e| rex_client::remote::hosts::desktop_address(e).ok());
                let socket = catalog
                    .find_endpoint(&host.endpoints)
                    .map(|h| h.tunnel.socket().to_owned());
                (host.label.clone(), url, socket)
            })
            .collect();
        let current = crate::workspace::hosts::workspace_host(&local, cx);
        let work = cx.background_spawn(async move {
            let mut pages = Vec::new();
            for (label, known, socket) in
                std::iter::once((current, None, Some(local))).chain(targets)
            {
                let url = match (known, socket) {
                    (Some(url), _) => Some(url),
                    (None, Some(socket)) => run_file_task(rex_api::server::server_status(&socket))
                        .ok()
                        .and_then(|status| status.tailscale.address().ok().map(str::to_owned)),
                    _ => None,
                };
                if let Some(url) = url
                    && !pages.iter().any(|(_, u, _)| u == &url)
                    && let Ok(code) = QrCode::encode_text(&url, QrCodeEcc::Medium)
                {
                    pages.push((label, url, code));
                }
            }
            pages
        });
        cx.spawn(async move |panel, cx| {
            let pages = work.await;
            let _ = panel.update(cx, |panel, cx| {
                panel.host_codes = pages;
                cx.notify();
            });
        })
        .detach();
    }

    fn request(&mut self, action: Option<PairingAction>, cx: &mut Context<Self>) {
        if self.loading || action.is_none() && self.task.is_some() {
            return;
        }
        let mutation = action.is_some();
        let opening = matches!(action, Some(PairingAction::Open(_)));
        self.loading = mutation || self.status.is_none();
        if mutation {
            self.error = None;
            self.poll_error = false;
            self.task = None;
        }
        if opening {
            self.code = None;
            self.link = None;
            self.owned_until = None;
        }
        let socket = self.socket.clone();
        let cleanup_socket = socket.clone();
        let task = cx.background_spawn(async move {
            run_file_task(async move {
                if let Some(action) = action {
                    let update = api::perform(&socket, action).await?;
                    Ok::<_, rex_api::ApiError>((Some(update.pairing), update.link))
                } else {
                    Ok((api::status(&socket).await?, None))
                }
            })
        });
        let completion = cx.spawn(async move |panel, cx| {
            let outcome = task.await;
            let cleanup = opening && outcome.is_ok();
            if panel
                .update(cx, |panel, cx| {
                    panel.loading = false;
                    panel.task = None;
                    match outcome {
                        Ok((status, link)) => {
                            if mutation || panel.poll_error {
                                panel.error = None;
                                panel.poll_error = false;
                            }
                            panel.apply_status(status, link, cx);
                        }
                        Err(error) => {
                            if mutation || panel.error.is_none() || panel.poll_error {
                                panel.error = Some(format!("{error:#}"));
                                panel.poll_error = !mutation;
                            }
                        }
                    }
                    cx.notify();
                })
                .is_err()
                && cleanup
            {
                close_enrollment(cleanup_socket, cx.background_executor());
            }
        });
        if mutation {
            completion.detach();
        } else {
            self.task = Some(completion);
        }
        if mutation || self.status.is_none() {
            cx.notify();
        }
    }

    fn apply_status(&mut self, status: Option<PairingStatus>, link: Option<String>, cx: &App) {
        if link.is_none()
            && self
                .status
                .as_ref()
                .and_then(|status| status.open_until.as_ref())
                != status
                    .as_ref()
                    .and_then(|status| status.open_until.as_ref())
        {
            self.code = None;
            self.link = None;
            self.owned_until = None;
        }
        if let Some(link) = link {
            self.code = None;
            self.link = None;
            self.owned_until = status.as_ref().and_then(|status| status.open_until.clone());
            match QrCode::encode_text(&link, QrCodeEcc::Medium)
                .context("Unable to encode pairing link")
            {
                Ok(code) => {
                    self.code = Some(code);
                    self.link = Some(link);
                }
                Err(error) => self.error = Some(error.to_string()),
            }
        }
        if status
            .as_ref()
            .is_none_or(|status| status.open_until.is_none())
        {
            self.code = None;
            self.link = None;
            self.owned_until = None;
        }
        if status.is_none() {
            let remote = cx
                .global::<super::hosts::RemoteHosts>()
                .lease(&self.socket)
                .is_some();
            self.error = Some(pairing_unavailable_message(remote).into());
        }
        self.status = status;
        self.expire_link();
    }

    fn expire_link(&mut self) -> bool {
        let Some(status) = self.status.as_mut() else {
            return false;
        };
        let expired = status.open_until.as_deref().is_some_and(|deadline| {
            time::OffsetDateTime::parse(deadline, &time::format_description::well_known::Rfc3339)
                .map_or(true, |deadline| deadline <= time::OffsetDateTime::now_utc())
        });
        if expired {
            status.open_until = None;
            status.request = None;
            self.code = None;
            self.link = None;
            self.owned_until = None;
        }
        expired
    }

    fn action_button(
        &self,
        id: impl Into<gpui::SharedString>,
        label: &'static str,
        action: impl Fn() -> PairingAction + 'static,
        colors: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        list_action_button(id, label, colors)
            .when(self.loading, |button| button.opacity(0.5))
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.request(Some(action()), cx);
            }))
    }

    fn pairing_window(&self, status: &PairingStatus, c: Colors, cx: &mut Context<Self>) -> Div {
        let mut section = div().flex().flex_col().gap(px(12.));
        if let Some(code) = &self.code {
            section = section
                .child(qr_code(code.clone()))
                .child("Scan with Rex on your other device. This link expires after five minutes.");
        }
        let mut buttons = div().flex().flex_wrap().gap(px(8.));
        if self.link.is_some() {
            buttons = buttons.child(
                list_action_button("copy-pairing-link", "Copy Link", c).on_click(cx.listener(
                    |panel, _, _, cx| {
                        if let Some(link) = &panel.link {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(link.clone()));
                        }
                    },
                )),
            );
        }
        let is_open = status.open_until.is_some();
        buttons = buttons.child(self.action_button(
            "open-pairing",
            if is_open {
                "New Pairing Link"
            } else {
                "Pair New Device"
            },
            || PairingAction::Open(None),
            c,
            cx,
        ));
        if is_open {
            if status.request.is_none() {
                section = section.child("Waiting for a device to ask to pair…");
            }
            buttons = buttons.child(self.action_button(
                "stop-pairing",
                "Stop Pairing",
                || PairingAction::Close,
                c,
                cx,
            ));
        }
        section.child(buttons)
    }

    fn approval(&self, status: &PairingStatus, c: Colors, cx: &mut Context<Self>) -> Option<Div> {
        let request = status.request.as_ref()?;
        let confirm_id = request.device_id.clone();
        let reject_id = request.device_id.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(request.name.clone().unwrap_or_else(|| "New device".into()))
                .child(div().text_size(px(28.)).child(request.code.clone()))
                .child("Check that your device shows this same code before allowing it to connect.")
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(self.action_button(
                            "confirm-pairing",
                            "Codes Match — Pair",
                            move || PairingAction::Confirm(confirm_id.clone()),
                            c,
                            cx,
                        ))
                        .child(self.action_button(
                            "reject-pairing",
                            "Reject",
                            move || PairingAction::Reject(reject_id.clone()),
                            c,
                            cx,
                        )),
                ),
        )
    }

    fn devices(&self, status: &PairingStatus, c: Colors, cx: &mut Context<Self>) -> Div {
        let mut list = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .pt(px(14.))
            .border_t_1()
            .border_color(rgb(c.line))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Paired Devices"),
            );
        if status.devices.is_empty() {
            return list.child(
                div()
                    .text_color(rgb(c.muted))
                    .child("No paired devices yet."),
            );
        }
        for device in &status.devices {
            let id = device.id.clone();
            let title = device.name.clone().unwrap_or_else(|| device.id.clone());
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(title)
                            .child(div().text_color(rgb(c.muted)).child(if device.connected {
                                "Connected"
                            } else {
                                "Offline"
                            })),
                    )
                    .child(self.action_button(
                        format!("remove-{}", device.id),
                        "Remove",
                        move || PairingAction::Remove(id.clone()),
                        c,
                        cx,
                    )),
            );
        }
        list
    }
}

impl Render for Pairing {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Colors::appearance(window, cx);
        let mut content = div()
            .text_size(px(14.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .px(px(14.))
            .py(px(8.));
        let count = self.host_codes.len() + 1;
        let page = self.host_page.min(count.saturating_sub(1));
        if count > 1 {
            let mut nav = div().flex().items_center().gap(px(8.));
            for (id, label, to) in [
                ("previous-host", "Previous Host", (page + count - 1) % count),
                ("next-host", "Next Host", (page + 1) % count),
            ] {
                nav = nav.child(list_action_button(id, label, c).on_click(cx.listener(
                    move |panel, _, _, cx| {
                        panel.host_page = to;
                        cx.notify();
                    },
                )));
            }
            content = content.child(nav);
        }
        if let Some((label, url, code)) = page
            .checked_sub(1)
            .and_then(|index| self.host_codes.get(index))
        {
            let url = url.clone();
            content = content
                .child(label.clone())
                .child(qr_code(code.clone()))
                .child(url.clone())
                .child(
                    list_action_button("copy-remote-address", "Copy URL", c).on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()))
                        },
                    ),
                );
        } else if !self.token_pairing {
            content = content.child("Superlogical Networking is off. You can still manage devices paired with this server.");
            if self.host_codes.is_empty() {
                content = content.child("Enable Tailscale on the server or add a saved HTTPS host to show its connection code.");
            }
        }
        if page == 0
            && let Some(status) = &self.status
        {
            let label = match status.state {
                PairingState::Off => "Pair a device to connect to this Rex server.",
                PairingState::Starting => "Bringing pairing online…",
                PairingState::On => "Paired devices can connect to this Rex server.",
            };
            if self.token_pairing {
                content = content.child(label);
                if let Some(approval) = self.approval(status, c, cx) {
                    content = content.child(approval);
                }
                content = content.child(self.pairing_window(status, c, cx));
            }
            if let Some(error) = &status.error {
                content = content.child(pairing_diagnostic(error));
            }
            content = content.child(self.devices(status, c, cx));
        } else if self.loading && self.status.is_none() {
            content = content.child("Checking pairing availability…");
        }
        if let Some(error) = &self.error {
            content = content.child(pairing_diagnostic(error));
        }
        let footer = div()
            .flex()
            .flex_shrink_0()
            .justify_end()
            .p(px(10.))
            .gap(px(8.))
            .when(self.error.is_some(), |row| {
                row.child(
                    list_action_button("refresh-pairing", "Refresh", c).on_click(cx.listener(
                        |panel, _, _, cx| {
                            panel.error = None;
                            panel.poll_error = false;
                            panel.request(None, cx);
                        },
                    )),
                )
            })
            .child(
                list_action_button("close-pairing", "Close", c)
                    .on_click(|_, window, _| window.remove_window()),
            );
        auxiliary::frame(window, c.background, c.text)
            .track_focus(&self.focus)
            .on_key_down(|event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                    cx.stop_propagation();
                }
            })
            .child(auxiliary::titlebar(window, "Pair Device", c.text, c.hover))
            .child(
                div()
                    .mx(px(10.))
                    .py(px(6.))
                    .bg(rgb(c.field))
                    .border_1()
                    .border_color(rgb(c.line))
                    .rounded(px(9.))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("pairing-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(content),
                    ),
            )
            .child(footer)
            .children(window_resize_handles(window))
    }
}

fn pairing_diagnostic(detail: &str) -> String {
    let text = detail.to_ascii_lowercase();
    let advice = if text.contains("rex-net-pair") || text.contains("missing helper") {
        "Check that rex-net-pair is installed alongside Rex and executable by the server user."
    } else if [
        "offline",
        "network is unreachable",
        "no such host",
        "timed out",
        "timeout",
        "relay",
    ]
    .iter()
    .any(|term| text.contains(term))
    {
        "Check the server’s network and DNS, then retry pairing."
    } else if text.contains("helper") || text.contains("pairing service") || text.contains("plugin")
    {
        "Check the pairing service in the server logs, then retry."
    } else {
        return detail.to_owned();
    };
    format!("{advice}\n{detail}")
}

#[test]
fn pairing_failures_keep_server_details_and_explain_next_steps() {
    for (detail, expected) in [
        ("rex-net-pair missing", "installed"),
        ("network is unreachable", "DNS"),
        ("pairing service stopped", "server logs"),
    ] {
        let message = pairing_diagnostic(detail);
        assert!(message.contains(expected) && message.contains(detail));
    }
    assert_eq!(pairing_diagnostic("Denied"), "Denied");
}

fn pairing_unavailable_message(remote: bool) -> &'static str {
    if remote {
        "Manage pairing through the server’s local connection."
    } else {
        "This Rex server did not report pairing status."
    }
}

fn close_enrollment(socket: PathBuf, executor: &gpui::BackgroundExecutor) {
    executor
        .spawn(async move {
            let _ = run_file_task(api::perform(&socket, PairingAction::Close));
        })
        .detach();
}

pub(crate) const APP_STORE: &str = "https://apps.apple.com/app/id6813649254";

pub(crate) fn app_store_qr() -> impl IntoElement {
    static CODE: std::sync::LazyLock<Option<QrCode>> =
        std::sync::LazyLock::new(|| QrCode::encode_text(APP_STORE, QrCodeEcc::Medium).ok());
    match CODE.clone() {
        Some(code) => qr_code(code).into_any_element(),
        None => div().child(APP_STORE).into_any_element(),
    }
}

fn qr_code(code: QrCode) -> impl IntoElement {
    let width = code.size() + 8;
    let cell = (244 / width).max(1);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.paint_quad(fill(bounds, rgb(0xffffff)));
            for y in 0..code.size() {
                for x in 0..code.size() {
                    if code.get_module(x, y) {
                        let origin = bounds.origin
                            + point(px(((x + 4) * cell) as f32), px(((y + 4) * cell) as f32));
                        window.paint_quad(fill(
                            Bounds {
                                origin,
                                size: size(px(cell as f32), px(cell as f32)),
                            },
                            rgb(0x000000),
                        ));
                    }
                }
            }
        },
    )
    .size(px((width * cell) as f32))
    .flex_shrink_0()
}

#[test]
fn pairing_unavailable_only_redirects_remote_connections() {
    assert_eq!(
        pairing_unavailable_message(false),
        "This Rex server did not report pairing status."
    );
    assert_eq!(
        pairing_unavailable_message(true),
        "Manage pairing through the server’s local connection."
    );
}
