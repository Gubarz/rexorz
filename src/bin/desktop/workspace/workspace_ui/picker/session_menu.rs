use super::*;
use crate::workspace::workspace_ui::activity_hosts::SidebarHostAction;
use gpui::{Corner, Div, anchored, point};

#[derive(Clone, Copy)]
pub(super) struct Anchor {
    corner: Corner,
    position: Point<Pixels>,
    viewport: gpui::Size<Pixels>,
}

impl Anchor {
    pub(super) fn wrap(self, menu: impl Styled + IntoElement) -> gpui::AnyElement {
        let height = (self.viewport.height - px(18.)).max(px(120.));
        let width = (self.viewport.width - px(18.)).max(px(120.));
        anchored()
            .anchor(self.corner)
            .position(self.position)
            .snap_to_window_with_margin(px(8.))
            .child(menu.max_w(width).max_h(height))
            .into_any_element()
    }
}

impl WorkspaceUi {
    pub(in crate::workspace::workspace_ui) fn open_session_menu(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = window.viewport_size();
        let bounds = self
            .appearance
            .session_selector_bounds
            .get()
            .unwrap_or_else(|| Bounds::new(position, gpui::size(px(0.), px(0.))));
        let offset = px(5.);
        let (corner, position) = match cx.global::<Preferences>().window.toolbar_layout {
            ToolbarLayout::Bottom => (
                Corner::BottomLeft,
                point(bounds.origin.x, bounds.origin.y - offset),
            ),
            ToolbarLayout::Left => (
                Corner::TopLeft,
                point(bounds.right() + offset, bounds.origin.y),
            ),
            ToolbarLayout::Right => (
                Corner::TopRight,
                point(bounds.origin.x - offset, bounds.origin.y),
            ),
            ToolbarLayout::Top => (
                Corner::TopLeft,
                point(bounds.origin.x, bounds.bottom() + offset),
            ),
        };
        self.open_sheet(
            Sheet::SessionMenu(Default::default()),
            String::new(),
            window,
            cx,
        );
        let selected = self
            .choices(cx)
            .iter()
            .position(|choice| choice.args["current"] == true);
        if let Some(picker) = &mut self.picker
            && matches!(picker.kind, Sheet::SessionMenu(_))
        {
            picker.session_menu_anchor = Some(Anchor {
                corner,
                position,
                viewport,
            });
            if let Some(index) = selected {
                picker.chosen = index;
                picker.scroll.scroll_to_item(index);
            }
        }
    }

    pub(super) fn session_menu_rows(&self) -> Vec<Choice> {
        let mut hosts: Vec<_> = self.host_connections().collect();
        hosts.sort_unstable_by_key(|host| host.identity.id.0);
        let mut rows = Vec::new();
        for host in hosts {
            let name = if host.identity.is_local() {
                "This computer"
            } else {
                host.identity.name.as_str()
            };
            let can_create = self.can_use_sidebar_host_action(host, SidebarHostAction::NewSession);
            let header = json!({"id":host.identity.id.0,"name":name,"local":host.identity.is_local(),"can_create":can_create});
            let sessions = host
                .session
                .state
                .as_ref()
                .map_or(&[][..], |state| state.sessions.as_slice());
            for (i, session) in sessions.iter().enumerate() {
                let active = self.connection.identity.id == host.identity.id
                    && host
                        .session
                        .state
                        .as_ref()
                        .and_then(|state| state.view.as_ref())
                        .is_some_and(|view| view.session_id == session.session_id);
                let title = label(&session.label, &format!("Session {}", i + 1));
                rows.push(Choice {
                    title: format!("{title} · {name}"),
                    action: "session.select".into(),
                    args: json!({"session_id":session.session_id,"menu_host":header,"current":active,"display":{"title":title}}),
                });
            }
            if sessions.is_empty() && can_create {
                let title = "New Session";
                rows.push(Choice {
                    title: format!("{title} · {name}"),
                    action: "session.new".into(),
                    args: json!({"menu_host":header,"display":{"title":title}}),
                });
            }
        }
        for (title, action) in [
            ("New Session", "session.new"),
            ("Switch Host…", "client.host.switch"),
            ("Add Remote Host…", "client.host.add"),
        ] {
            if self.can(action, &Value::Null) {
                rows.push(Choice {
                    title: title.into(),
                    action: action.into(),
                    args: Value::Null,
                });
            }
        }
        rows
    }

    pub(super) fn choose_session_menu_row(
        &mut self,
        row: &Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = row.args["menu_host"]["id"].as_u64().map(HostId) else {
            return;
        };
        if row.action == "session.new" {
            if row.args["menu_host"]["can_create"] == true {
                self.close_sheet(window, cx);
                self.use_sidebar_host_action(id, SidebarHostAction::NewSession, window, cx);
            }
        } else if let Some(session) = row.args["session_id"].as_str() {
            self.close_sheet(window, cx);
            self.select_attached_host(id, window, cx);
            if self.connection.identity.id == id {
                self.send(WorkspaceAction::SelectSession(session.into()), cx);
            }
        }
    }

    pub(super) fn session_menu_heading(
        &self,
        host: &Value,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Div {
        use crate::workspace::workspace_ui::chrome::line_icon;

        let icon = crate::workspace::workspace_ui::activity_hosts::host_icon(host["local"] == true);
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_1()
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(host["name"].as_str().unwrap_or_default().to_owned()),
            )
            .when_some(
                host["id"]
                    .as_u64()
                    .map(HostId)
                    .filter(|_| host["can_create"] == true),
                |row, id| {
                    row.child(
                        div()
                            .id(("session-menu-new", id.0))
                            .h(px(22.))
                            .w(px(25.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(move |button| button.bg(rgb(c.hover)).text_color(rgb(c.text)))
                            .tooltip(|window, cx| {
                                crate::workspace::workspace_ui::hint(
                                    "New Session on this host",
                                    window,
                                    cx,
                                )
                            })
                            .child(line_icon(&[&[(3, 8), (13, 8)], &[(8, 3), (8, 13)]]))
                            .on_click(cx.listener(move |ui, _, window, cx| {
                                ui.close_sheet(window, cx);
                                ui.use_sidebar_host_action(
                                    id,
                                    SidebarHostAction::NewSession,
                                    window,
                                    cx,
                                );
                            })),
                    )
                },
            )
    }
}
