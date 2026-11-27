use super::*;
use rex_client::remote::operations::{TunnelInfo, tunnel_info};

pub(super) struct TunnelPane {
    socket: PathBuf,
    session: String,
    block: String,
    info: Option<Result<TunnelInfo, String>>,
    task: Option<gpui::Task<()>>,
}

impl TunnelPane {
    pub(super) fn new(
        socket: PathBuf,
        session: String,
        block: String,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut pane = Self {
            socket,
            session,
            block,
            info: None,
            task: None,
        };
        pane.refresh(cx);
        pane
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        let (socket, session, block) = (
            self.socket.clone(),
            self.session.clone(),
            self.block.clone(),
        );
        let fetch = cx.background_spawn(async move { tunnel_info(&socket, &session, &block) });
        self.task = Some(cx.spawn(async move |view, cx| {
            let result = fetch.await.map_err(|error| error.to_string());
            let _ = view.update(cx, |view, cx| {
                view.task = None;
                view.info = Some(result);
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for TunnelPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = Chrome::appearance(window, cx);
        let mut rows = div().flex().flex_col().gap_2().min_w_0();
        let title = match self.info.as_ref() {
            Some(Ok(info)) => {
                let (direction, source, destination) = match info.flavor.as_str() {
                    "dial" => (
                        "Local TCP Forward",
                        info.client_address.as_deref(),
                        info.target.as_deref(),
                    ),
                    "listen" => (
                        "Remote TCP Forward",
                        info.address.as_deref(),
                        info.client_target.as_deref(),
                    ),
                    _ => ("TCP Tunnel", None, None),
                };
                for (label, value) in [("Listening on", source), ("Destination", destination)] {
                    if let Some(value) = value {
                        rows = rows.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(div().text_color(rgb(c.muted)).child(label))
                                .child(div().truncate().child(value.to_owned())),
                        );
                    }
                }
                rows = rows.child(div().text_color(rgb(c.muted)).child(format!(
                    "{} active {}",
                    info.connections,
                    if info.connections == 1 {
                        "connection"
                    } else {
                        "connections"
                    }
                )));
                direction
            }
            Some(Err(error)) => {
                rows = rows.child(div().text_color(rgb(c.muted)).child(error.clone()));
                "TCP Tunnel"
            }
            None => {
                rows = rows.child(
                    div()
                        .text_color(rgb(c.muted))
                        .child("Loading tunnel status…"),
                );
                "TCP Tunnel"
            }
        };
        div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .bg(rgb(c.panel))
            .text_color(rgb(c.text))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_2()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .when(self.task.is_none(), |bar| {
                        bar.child(
                            div()
                                .id("refresh-tunnel")
                                .tab_index(0)
                                .cursor_pointer()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .hover(move |button| button.bg(rgb(c.hover)))
                                .child("Refresh")
                                .on_click(cx.listener(|pane, _, _, cx| pane.refresh(cx))),
                        )
                    }),
            )
            .child(rows)
    }
}
