use super::chrome::{ACTION_HEIGHT, ACTION_INSET, ACTION_WIDTH, line_icon};
use super::*;
use crate::workspace::hosts::RemoteHosts;
use gpui::Div;
use rex_api::workspace::action::ActionOrigin;
use rex_config::hosts::SavedHost;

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

fn saved_host_icon(icon: &str) -> gpui::AnyElement {
    match icon {
        "globe" => line_icon(&[
            &[
                (1, 8),
                (2, 4),
                (5, 2),
                (8, 1),
                (11, 2),
                (14, 4),
                (15, 8),
                (14, 12),
                (11, 14),
                (8, 15),
                (5, 14),
                (2, 12),
                (1, 8),
            ],
            &[(8, 1), (5, 5), (5, 11), (8, 15), (11, 11), (11, 5), (8, 1)],
            &[(1, 8), (15, 8)],
        ]),
        "cloud" => line_icon(&[&[
            (4, 13),
            (1, 11),
            (1, 8),
            (3, 6),
            (5, 6),
            (6, 4),
            (8, 3),
            (11, 3),
            (13, 5),
            (13, 7),
            (15, 9),
            (15, 11),
            (13, 13),
            (4, 13),
        ]]),
        "macbook" => line_icon(&[
            &[(3, 11), (3, 3), (13, 3), (13, 11)],
            &[(1, 11), (15, 11), (13, 13), (3, 13), (1, 11)],
        ]),
        "mac-mini" => line_icon(&[
            &[
                (1, 7),
                (4, 4),
                (12, 4),
                (15, 7),
                (15, 12),
                (1, 12),
                (1, 7),
                (15, 7),
            ],
            &[(11, 10), (12, 10)],
        ]),
        "mac-studio" => line_icon(&[
            &[
                (2, 5),
                (4, 3),
                (12, 3),
                (14, 5),
                (14, 13),
                (2, 13),
                (2, 5),
                (14, 5),
            ],
            &[(4, 10), (5, 10)],
            &[(8, 10), (11, 10)],
        ]),
        "desktop" => host_icon(true),
        _ => host_icon(false),
    }
}

#[derive(Clone)]
struct SavedHostDrag {
    id: String,
    label: String,
    index: usize,
}

impl Render for SavedHostDrag {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        super::tabs::drag_label(self.label.clone(), Chrome::appearance(window, cx))
    }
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
                    self.perform(
                        Invocation::local("session.new", &Value::Null, ActionOrigin::Click),
                        window,
                        cx,
                    );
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
        let (name, icon) = if host.identity.is_local() {
            ("Local".into(), host_icon(true))
        } else if let Some(saved) = cx
            .global::<RemoteHosts>()
            .saved_host(&host.identity.canonical_key)
        {
            (saved.label.clone(), saved_host_icon(&saved.icon))
        } else {
            (host.identity.name.clone(), host_icon(false))
        };
        let read_only = host.identity.read_only;
        let mut row = div()
            .id(("attached-host", id.0))
            .flex()
            .items_center()
            .gap(px(3.))
            .pl(px(5.))
            .pr(px(ACTION_INSET))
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
                    .child(div().text_color(rgb(c.muted)).child(icon))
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
        let hosts = cx.global::<RemoteHosts>();
        let mut named = HashSet::new();
        let mut rows = Vec::new();
        for (index, host) in hosts.saved.iter().enumerate() {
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
                let label = hosts.alias_label(&host.endpoints).map_or_else(
                    || host.label.clone(),
                    |name| format!("{} · Same server as {name}", host.label),
                );
                rows.push((label, json!({"saved_host":host}), Some(index)));
            }
            named.extend(keys);
        }
        for address in &cx.global::<Preferences>().history.remote_hosts {
            if let Ok(key) = rex_client::remote::hosts::desktop_address(address)
                && !self
                    .host_connections()
                    .any(|host| host.identity.canonical_key == key)
                && named.insert(key)
            {
                rows.push((address.clone(), json!({"host":address}), None));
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
            .pr(px(ACTION_INSET))
            .pt_2()
            .child(
                div()
                    .pl_2()
                    .text_size(px(11.))
                    .text_color(rgb(c.muted))
                    .child("Saved Hosts"),
            );
        for (index, (label, args, saved)) in rows.into_iter().enumerate() {
            let open = args.clone();
            list = list.child(
                div()
                    .id(("saved-host-attach", index))
                    .group("saved-host")
                    .relative()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_h(px(26.))
                    .rounded(px(5.))
                    .child(
                        div()
                            .id("saved-host-name")
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .flex_1()
                            .min_w_0()
                            .pl_2()
                            .py_1()
                            .rounded(px(4.))
                            .cursor_pointer()
                            .hover(move |style| style.bg(rgb(c.hover)))
                            .when_some(saved, |name, position| {
                                let host = &hosts.saved[position];
                                name.child(saved_host_icon(&host.icon)).when(
                                    hosts.saved.len() > 1,
                                    |name| {
                                        name.on_drag(
                                            SavedHostDrag {
                                                id: host.id.clone(),
                                                label: host.label.clone(),
                                                index: position,
                                            },
                                            |drag, _, _, cx| cx.new(|_| drag.clone()),
                                        )
                                    },
                                )
                            })
                            .child(div().min_w_0().truncate().child(label))
                            .on_click(cx.listener(move |ui, _, window, cx| {
                                ui.perform(
                                    Invocation::local(
                                        "client.host.switch",
                                        &args,
                                        ActionOrigin::Click,
                                    ),
                                    window,
                                    cx,
                                )
                            })),
                    )
                    .child(
                        host_button("saved-host-new-window", "↗", "Open Host in New Window", c)
                            .on_click(cx.listener(move |ui, _, window, cx| {
                                ui.perform(
                                    Invocation::local(
                                        "client.host.open_in_new_window",
                                        &open,
                                        ActionOrigin::Click,
                                    ),
                                    window,
                                    cx,
                                )
                            })),
                    )
                    .when_some(saved, |row, position| {
                        let host = &hosts.saved[position];
                        let id = host.id.clone();
                        let next = hosts.saved.get(position + 1);
                        let after = next.map(|next| next.id.clone()).unwrap_or_default();
                        row.child(saved_host_actions(
                            host,
                            position > 0,
                            next.is_some(),
                            c,
                            cx,
                        ))
                        .drag_over::<SavedHostDrag>(move |style, drag, _, _| {
                            let style = style.border_color(rgb(c.accent));
                            match drag.index.cmp(&position) {
                                std::cmp::Ordering::Less => style.border_b_1(),
                                std::cmp::Ordering::Greater => style.border_t_1(),
                                std::cmp::Ordering::Equal => style,
                            }
                        })
                        .on_drop(cx.listener(
                            move |ui, drag: &SavedHostDrag, _, cx| {
                                if drag.id != id {
                                    let before = if drag.index < position { &after } else { &id };
                                    ui.move_saved_host_before(&drag.id, before, cx);
                                }
                            },
                        ))
                    }),
            );
        }
        Some(list.into_any_element())
    }
}

fn saved_host_actions(
    host: &SavedHost,
    up: bool,
    down: bool,
    c: Chrome,
    cx: &Context<WorkspaceUi>,
) -> Div {
    let edit = host.clone();
    let pencil = line_icon(&[
        &[(2, 14), (3, 10), (11, 2), (14, 5), (6, 13), (2, 14)],
        &[(9, 4), (12, 7)],
    ]);
    let mut actions = div()
        .absolute()
        .right(px(ACTION_WIDTH + 4.))
        .flex()
        .rounded(px(4.))
        .bg(rgb(c.panel))
        .invisible()
        .group_hover("saved-host", |style| style.visible())
        .child(
            host_button("saved-host-edit", pencil, "Edit Host", c).on_click(cx.listener(
                move |ui, _, window, cx| {
                    cx.stop_propagation();
                    ui.open_sheet(
                        Sheet::Host(picker::HostDialog::edit(edit.clone())),
                        String::new(),
                        window,
                        cx,
                    );
                },
            )),
        );
    for (enabled, down, id, title, icon) in [
        (up, false, "saved-host-up", "Move Host Up", "↑"),
        (down, true, "saved-host-down", "Move Host Down", "↓"),
    ] {
        if enabled {
            let host_id = host.id.clone();
            actions = actions.child(host_button(id, icon, title, c).on_click(cx.listener(
                move |ui, _, _, cx| {
                    cx.stop_propagation();
                    ui.move_saved_host(&host_id, down, cx);
                },
            )));
        }
    }
    actions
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
