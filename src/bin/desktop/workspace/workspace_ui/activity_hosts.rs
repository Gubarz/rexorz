use super::chrome::{ACTION_HEIGHT, ACTION_WIDTH};
use super::*;
use gpui::Div;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum SidebarHostAction {
    NewSession,
    OpenWindow,
    Disconnect,
}

impl SidebarHostAction {
    pub(super) const ALL: [Self; 3] = [Self::NewSession, Self::OpenWindow, Self::Disconnect];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::NewSession => "New Session",
            Self::OpenWindow => "Open in New Window",
            Self::Disconnect => "Disconnect Host",
        }
    }
}

pub(super) fn host_icon(local: bool) -> gpui::AnyElement {
    super::chrome::line_icon(if local {
        &[
            &[(1, 2), (15, 2), (15, 11), (1, 11), (1, 2)],
            &[(8, 11), (8, 14)],
            &[(5, 14), (11, 14)],
        ]
    } else {
        &[
            &[(2, 2), (14, 2), (14, 6), (2, 6), (2, 2)],
            &[(2, 9), (14, 9), (14, 13), (2, 13), (2, 9)],
        ]
    })
}

impl WorkspaceUi {
    pub(super) fn can_use_sidebar_host_action(
        &self,
        host: &HostConnection,
        action: SidebarHostAction,
    ) -> bool {
        match action {
            SidebarHostAction::NewSession => {
                host.session.commands.is_some() && !host.identity.read_only
            }
            SidebarHostAction::OpenWindow => true,
            SidebarHostAction::Disconnect => !host.identity.is_local() || !self.hosts.is_empty(),
        }
    }

    pub(super) fn use_sidebar_host_action(
        &mut self,
        id: HostId,
        action: SidebarHostAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self
            .host_connections()
            .find(|host| host.identity.id == id && self.can_use_sidebar_host_action(host, action))
        else {
            return;
        };
        match action {
            SidebarHostAction::NewSession => {
                self.select_attached_host(id, window, cx);
                if self.connection.identity.id == id {
                    self.perform("session.new", &Value::Null, "click", window, cx);
                }
            }
            SidebarHostAction::OpenWindow => {
                let endpoint = host.identity.socket.clone();
                let session = host
                    .session
                    .state
                    .as_ref()
                    .and_then(|state| state.view.as_ref())
                    .map(|view| view.session_id.clone());
                if let Err(error) = self.open_host_here(
                    endpoint,
                    session,
                    host.identity.read_only,
                    true,
                    window,
                    cx,
                ) {
                    self.connection_notice(Some(error.to_string()), cx);
                }
            }
            SidebarHostAction::Disconnect => {
                if let Err(error) = self.disconnect_attached_host(id, window, cx) {
                    self.connection_notice(Some(error.to_string()), cx);
                }
            }
        }
    }

    pub(super) fn host_heading(
        &self,
        host: &HostConnection,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let id = host.identity.id;
        let active = self.connection.identity.id == id;
        let ready = host.session.commands.is_some();
        let name = if host.identity.is_local() {
            "Local".into()
        } else {
            host.identity.name.clone()
        };
        let read_only = host.identity.read_only;
        let mut row = div()
            .id(("attached-host", id.0))
            .flex()
            .items_center()
            .gap(px(3.))
            .pl(px(5.))
            .min_h(px(29.))
            .rounded(px(6.))
            .flex_shrink_0()
            .child(
                div()
                    .id("host-collapse")
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |ui, _, _, cx| {
                        if ui.connection.identity.id == id {
                            ui.connection.collapsed = !ui.connection.collapsed;
                        } else if let Some(host) =
                            ui.hosts.iter_mut().find(|host| host.identity.id == id)
                        {
                            host.collapsed = !host.collapsed;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_color(rgb(c.muted))
                            .child(host_icon(host.identity.is_local())),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(rgb(if active { c.text } else { c.muted }))
                            .child(name),
                    )
                    .child(
                        div()
                            .size(px(5.))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(rgb(if ready { 0x60b58a } else { c.muted })),
                    )
                    .when(read_only, |row| {
                        row.child(
                            div()
                                .text_size(px(10.))
                                .text_color(rgb(c.muted))
                                .child("RO"),
                        )
                    })
                    .child(
                        div()
                            .text_color(rgb(c.muted))
                            .child(super::chrome::line_icon(if host.collapsed {
                                &[&[(5, 4), (9, 8), (5, 12)]]
                            } else {
                                &[&[(3, 6), (7, 10), (11, 6)]]
                            })),
                    ),
            );
        let action = SidebarHostAction::NewSession;
        let has_inline_new_session = !host.collapsed
            && host
                .session
                .state
                .as_ref()
                .is_some_and(|state| state.sessions.is_empty());
        if !has_inline_new_session && self.can_use_sidebar_host_action(host, action) {
            row = row.child(
                host_button(
                    "host-new-session",
                    super::chrome::chrome_glyph("ui-plus", c),
                    action.label(),
                    c,
                )
                .on_click(cx.listener(move |ui, _, window, cx| {
                    ui.use_sidebar_host_action(id, action, window, cx);
                })),
            );
        }
        self.with_context_menu(row, super::context_menu::MenuTarget::Host(id), cx)
            .into_any_element()
    }

    pub(super) fn saved_host_rows(
        &self,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let hosts = cx.global::<crate::workspace::hosts::RemoteHosts>();
        let mut named = HashSet::new();
        let mut rows = Vec::new();
        for host in &hosts.saved {
            let keys: Vec<_> = host
                .desktop_endpoints()
                .filter_map(|endpoint| rex_client::remote::hosts::desktop_address(endpoint).ok())
                .collect();
            if keys.is_empty() {
                continue;
            }
            if !self
                .host_connections()
                .any(|host| keys.contains(&host.identity.canonical_key))
            {
                rows.push((host.label.clone(), json!({"saved_host":host})));
            }
            named.extend(keys);
        }
        for address in &cx.global::<Preferences>().remote_hosts {
            if let Ok(key) = rex_client::remote::hosts::desktop_address(address)
                && !self
                    .host_connections()
                    .any(|host| host.identity.canonical_key == key)
                && named.insert(key)
            {
                rows.push((address.clone(), json!({"host":address})));
            }
        }
        if rows.is_empty() {
            return None;
        }
        let mut list = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(3.))
            .pt_2()
            .child(
                div()
                    .pl_2()
                    .text_size(px(11.))
                    .text_color(rgb(c.muted))
                    .child("Saved Hosts"),
            );
        for (index, (label, args)) in rows.into_iter().enumerate() {
            let open = args.clone();
            list = list.child(
                div()
                    .id(("saved-host-attach", index))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_h(px(26.))
                    .rounded(px(5.))
                    .child(
                        div()
                            .id("saved-host-name")
                            .flex_1()
                            .min_w_0()
                            .pl_2()
                            .py_1()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(rgb(c.hover)))
                            .child(div().truncate().child(label))
                            .on_click(cx.listener(move |ui, _, window, cx| {
                                ui.perform("client.host.switch", &args, "click", window, cx)
                            })),
                    )
                    .child(
                        host_button("saved-host-new-window", "↗", "Open Host in New Window", c)
                            .on_click(cx.listener(move |ui, _, window, cx| {
                                ui.perform(
                                    "client.host.open_in_new_window",
                                    &open,
                                    "click",
                                    window,
                                    cx,
                                )
                            })),
                    ),
            );
        }
        Some(list.into_any_element())
    }
}

fn host_button(
    id: &'static str,
    icon: impl IntoElement,
    title: &'static str,
    c: Chrome,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .w(px(ACTION_WIDTH))
        .h(px(ACTION_HEIGHT))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .flex_shrink_0()
        .text_color(rgb(c.muted))
        .hover(move |style| style.bg(rgb(c.hover)).text_color(rgb(c.text)))
        .tooltip(move |window, cx| super::chrome::hint(title, window, cx))
        .child(icon)
}
