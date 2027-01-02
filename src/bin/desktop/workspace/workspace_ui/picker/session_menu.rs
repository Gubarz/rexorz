use super::navigation::{Heading, Row, Section, Selection};
use super::{Chrome, Preferences, ProjectList, Sheet, ToolbarLayout, WorkspaceUi, label};
use crate::workspace::workspace_ui::activity_hosts::SidebarHostAction;
use gpui::{
    Bounds, Context, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px, rgb,
};
use gpui::{Corner, Div, anchored, point};
use rex_commands::Builtin;
use serde_json::Value;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::workspace::workspace_ui) struct Anchor {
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
        let anchor = Anchor {
            corner,
            position,
            viewport,
        };
        self.open_sheet(
            Sheet::SessionMenu {
                projects: ProjectList::default(),
                anchor,
            },
            String::new(),
            window,
            cx,
        );
        if let Some(picker) = &self.picker
            && matches!(picker.kind, Sheet::SessionMenu { .. })
            && let Some(index) = self
                .navigation_rows(picker, cx)
                .iter()
                .position(|row| row.current)
            && let Some(picker) = &mut self.picker
        {
            picker.chosen = index;
            picker.scroll.scroll_to_item(index);
        }
    }

    pub(super) fn session_rows(&self, menu: bool, rows: &mut Vec<Row>) {
        let mut hosts = if menu {
            self.host_connections().collect::<Vec<_>>()
        } else {
            vec![&self.connection]
        };
        hosts.sort_unstable_by_key(|host| host.identity.id.0);
        for host in hosts {
            let heading = menu.then(|| {
                Rc::new(Heading {
                    id: host.identity.id,
                    name: if host.identity.is_local() {
                        "This computer".into()
                    } else {
                        host.identity.name.clone()
                    },
                    local: host.identity.is_local(),
                    can_create: self
                        .can_use_sidebar_host_action(host, SidebarHostAction::NewSession),
                })
            });
            let sessions = host
                .session
                .state
                .as_ref()
                .map_or(&[][..], |state| state.sessions.as_slice());
            for (i, session) in sessions.iter().enumerate() {
                let title = label(&session.label, &format!("Session {}", i + 1));
                let mut row = Row::new(
                    Section::Sessions,
                    title,
                    Selection::Session {
                        host: menu.then_some(host.identity.id),
                        id: session.session_id.clone(),
                    },
                );
                row.current = self.connection.identity.id == host.identity.id
                    && host
                        .session
                        .state
                        .as_ref()
                        .and_then(|state| state.view.as_ref())
                        .is_some_and(|view| view.session_id == session.session_id);
                row.heading = heading.clone();
                rows.push(row);
            }
            if sessions.is_empty() && heading.as_ref().is_some_and(|host| host.can_create) {
                let mut row = Row::new(
                    Section::Sessions,
                    Builtin::SessionNew.title().into(),
                    Selection::NewOnHost(host.identity.id),
                );
                row.heading = heading;
                rows.push(row);
            }
        }
        for builtin in [Builtin::SessionNew, Builtin::HostSwitch, Builtin::HostAdd] {
            if (!menu && builtin != Builtin::SessionNew) || self.can(builtin.id(), &Value::Null) {
                let title = if builtin == Builtin::HostSwitch {
                    "Switch Host…"
                } else {
                    builtin.title()
                };
                rows.push(Row::new(
                    Section::Commands,
                    title.into(),
                    Selection::Builtin(builtin),
                ));
            }
        }
    }

    pub(super) fn session_menu_heading(
        &self,
        host: &Heading,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Div {
        use crate::workspace::workspace_ui::chrome::line_icon;

        let icon = crate::workspace::workspace_ui::activity_hosts::host_icon(host.local);
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .flex_1()
            .child(icon)
            .child(div().flex_1().min_w_0().truncate().child(host.name.clone()))
            .when_some(host.can_create.then_some(host.id), |row, id| {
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
            })
    }
}
