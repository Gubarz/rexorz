use super::navigation::{Destination, Filter, Navigator, Row, Scope, Section, Selection};
use super::{
    Caller, HostConnection, HostId, Picker, Preferences, ProjectList, Sheet, WorkspaceAction,
    WorkspaceUi, activity, label,
};
use crate::workspace::workspace_ui::activity_hosts::SidebarHostAction;
use gpui::{App, Context, Window};
use rex_api::workspace::LayoutAction;
use rex_commands::Builtin;
use rex_config::options::general::{DEVELOPER, QUICK_SWITCHER};
use serde_json::Value;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

fn since(now: OffsetDateTime, updated: OffsetDateTime) -> String {
    match (now - updated).whole_seconds() {
        ..=59 => "now".into(),
        secs @ 60..=3599 => format!("{}m", secs / 60),
        secs @ 3600..=86399 => format!("{}h", secs / 3600),
        secs => format!("{}d", secs / 86400),
    }
}

impl WorkspaceUi {
    pub(crate) fn new_quick_switcher(cx: &gpui::App) -> bool {
        let prefs = cx.global::<Preferences>();
        prefs.flag(DEVELOPER) && prefs.flag(QUICK_SWITCHER)
    }
    pub(crate) fn open_navigator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scope = Scope::Browse {
            projects: ProjectList::default(),
            filter: Filter::All,
        };
        self.open_sheet(
            Sheet::Navigate(Navigator::new(scope, cx)),
            String::new(),
            window,
            cx,
        );
    }

    pub(super) fn navigation_rows(&self, picker: &Picker, cx: &App) -> Vec<Row> {
        let query = picker.field.text().to_lowercase();
        let mut rows = Vec::new();
        let mut filter = Filter::All;
        match &picker.kind {
            Sheet::Sessions(_) => self.session_rows(false, &mut rows),
            Sheet::SessionMenu { .. } => self.session_rows(true, &mut rows),
            Sheet::ActivityFilter => self.activity_tab_rows(&mut rows, cx),
            Sheet::Navigate(nav) => {
                filter = nav.filter().unwrap_or_default();
                let search = Search {
                    scope: &nav.scope,
                    filter,
                    now: OffsetDateTime::now_utc(),
                    unified: Self::new_quick_switcher(cx),
                    empty: query.trim().is_empty(),
                };
                self.connection
                    .append_navigation_rows(&mut rows, &search, Destination::Here);
                if nav.filter().is_some() && !self.connection.identity.read_only {
                    for host in self.attached.iter() {
                        if !host.identity.read_only && host.session.commands.is_some() {
                            host.append_navigation_rows(
                                &mut rows,
                                &search,
                                Destination::Attached(host.identity.id),
                            );
                        }
                    }
                    for (handle, host) in self.connected_host_windows(picker.origin, cx) {
                        if !host.connection.identity.read_only {
                            host.connection.append_navigation_rows(
                                &mut rows,
                                &search,
                                Destination::Window(
                                    handle.window_id(),
                                    host.connection.identity.id,
                                ),
                            );
                        }
                    }
                }
            }
            _ => return rows,
        }
        if !query.is_empty() {
            let mut search = String::new();
            rows.retain(|row| row.matches(&query, &mut search));
        }
        let projects = picker
            .kind
            .projects()
            .filter(|_| filter.includes(Section::Projects))
            .map_or_else(Vec::new, |list| {
                list.rows(self.project_sources(), picker.field.text())
            });
        Row::merge(rows, projects)
    }

    fn activity_tab_rows(&self, rows: &mut Vec<Row>, cx: &App) {
        let Some(state) = &self.connection.session.state else {
            return;
        };
        let prefer_generated = cx
            .global::<Preferences>()
            .flag(rex_config::options::terminal::PREFER_GENERATED);
        for (i, session) in state.sessions.iter().enumerate() {
            let Some(view) = state.session_view(&session.session_id) else {
                continue;
            };
            let session_name = label(&session.label, &format!("Session {}", i + 1));
            for (j, tab) in view.windows.iter().enumerate() {
                let title = label(
                    &self
                        .connection
                        .tab_display_title(state, tab, prefer_generated),
                    &format!("Tab {}", j + 1),
                );
                let mut details = vec![session_name.clone()];
                for block in tab.layers.iter().flat_map(|layer| &layer.blocks) {
                    let pane = state.pane_title(block);
                    if !pane.is_empty() && pane != title && !details.contains(&pane) {
                        details.push(pane);
                    }
                }
                let target =
                    activity::Target::tab(session.session_id.clone(), tab.window_id.clone());
                let mut row = Row::new(Section::Tabs, title, Selection::Tab(target));
                row.detail = Some(details.join(" · "));
                rows.push(row);
            }
        }
    }

    pub(super) fn choose_navigation(
        &mut self,
        selection: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match selection {
            Selection::Expand(session) => {
                let nav = Navigator::new(Scope::Session(session), cx);
                self.open_sheet(Sheet::Navigate(nav), String::new(), window, cx);
            }
            Selection::Project(project) => self.choose_project_row(project, window, cx),
            Selection::Builtin(builtin) => {
                self.close_sheet(window, cx);
                self.act(builtin.id(), &Value::Null, window, cx);
            }
            Selection::Session { host, id } => {
                self.close_sheet(window, cx);
                if let Some(host) = host {
                    self.select_attached_host(host, window, cx);
                    if self.connection.identity.id != host {
                        return;
                    }
                } else if !self.can(Builtin::SessionSelect.id(), &Value::Null) {
                    return;
                }
                self.send(WorkspaceAction::SelectSession(id), cx);
            }
            Selection::NewOnHost(host) => {
                self.close_sheet(window, cx);
                self.use_sidebar_host_action(host, SidebarHostAction::NewSession, window, cx);
            }
            Selection::Tab(target) => {
                self.close_sheet(window, cx);
                self.open_activity_target(target, &mut Caller::Local, window, cx);
            }
            Selection::Navigate {
                destination,
                session,
                tab,
                block,
                ..
            } => {
                self.close_sheet(window, cx);
                match destination {
                    Destination::Here => (),
                    Destination::Attached(id) => {
                        if !self.attached.iter().any(|host| {
                            host.identity.id == id
                                && !host.identity.read_only
                                && host.session.commands.is_some()
                        }) {
                            return;
                        }
                        self.select_attached_host(id, window, cx);
                        if self.connection.identity.id != id {
                            return;
                        }
                    }
                    Destination::Window(id, host) => {
                        return self.navigate_other_host(
                            (id, host),
                            session,
                            tab,
                            block,
                            window,
                            cx,
                        );
                    }
                }
                self.send(
                    WorkspaceAction::Layout(LayoutAction::Navigate {
                        session,
                        window: tab,
                        block,
                    }),
                    cx,
                );
            }
        }
    }

    fn navigate_other_host(
        &self,
        (destination, expected_host): (gpui::WindowId, HostId),
        session: String,
        tab: Option<String>,
        block: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.connection.identity.read_only {
            return;
        }
        let origin = window.window_handle().downcast::<Self>();
        let origin_id = window.window_handle().window_id();
        cx.defer(move |cx| {
            let target = cx
                .windows()
                .into_iter()
                .find(|handle| handle.window_id() == destination)
                .and_then(|handle| handle.downcast::<Self>())
                .and_then(|handle| {
                    let host = handle.read(cx).ok()?;
                    if host.connection.identity.id != expected_host {
                        return None;
                    }
                    // Host IDs are window-local. A preferred window needs its own identity.
                    let preferred = cx
                        .windows()
                        .into_iter()
                        .filter(|window| window.window_id() != origin_id)
                        .filter_map(|window| window.downcast::<Self>())
                        .find_map(|window| {
                            let ui = window.read(cx).ok()?;
                            (ui.matches_host(&host.connection.identity.socket, false)
                                && ui
                                    .connection
                                    .session
                                    .state
                                    .as_ref()
                                    .and_then(|state| state.view.as_ref())
                                    .is_some_and(|view| view.session_id == session))
                            .then_some((window, ui.connection.identity.id))
                        });
                    preferred.or(Some((handle, expected_host)))
                });
            let jumped = target
                .and_then(|(handle, host)| {
                    handle
                        .update(cx, |ui, window, cx| {
                            if ui.connection.identity.id != host
                                || ui.connection.session.commands.is_none()
                                || ui.connection.identity.read_only
                                || !ui.role.is_workspace()
                            {
                                return false;
                            }
                            window.activate_window();
                            cx.activate(true);
                            ui.focus_terminal(window, cx);
                            ui.send(
                                WorkspaceAction::Layout(LayoutAction::Navigate {
                                    session,
                                    window: tab,
                                    block,
                                }),
                                cx,
                            );
                            true
                        })
                        .ok()
                })
                .unwrap_or(false);
            if !jumped && let Some(origin) = origin {
                let _ = origin.update(cx, |ui, _, cx| {
                    ui.connection_notice(Some("That Rex host disconnected".into()), cx)
                });
            }
        });
    }
}

struct Search<'a> {
    scope: &'a Scope,
    filter: Filter,
    now: OffsetDateTime,
    unified: bool,
    empty: bool,
}

impl HostConnection {
    fn append_navigation_rows(
        &self,
        rows: &mut Vec<Row>,
        search: &Search<'_>,
        destination: Destination,
    ) {
        let Some(state) = &self.session.state else {
            return;
        };
        let Search {
            scope,
            filter,
            now,
            unified,
            empty,
        } = *search;
        let browsing_sessions = !unified
            && matches!(scope, Scope::Browse { .. })
            && filter.includes(Section::Sessions)
            && empty;
        let panes = filter.includes(Section::Panes);
        let activity = (unified && filter == Filter::All) || filter == Filter::Activity;
        for session in &state.sessions {
            if matches!(scope, Scope::Session(id) if id != &session.session_id) {
                continue;
            }
            let Some(view) = state.session_view(&session.session_id) else {
                continue;
            };
            let title = label(&session.label, &session.session_id);
            let jump = |window: Option<&str>, block: Option<&str>, process: Option<&str>| {
                Selection::Navigate {
                    destination,
                    session: session.session_id.clone(),
                    tab: window.map(str::to_owned),
                    block: block.map(str::to_owned),
                    process: process.map(str::to_owned),
                }
            };
            if filter.includes(Section::Sessions) {
                let selection = if browsing_sessions && destination == Destination::Here {
                    Selection::Expand(session.session_id.clone())
                } else {
                    jump(None, None, None)
                };
                let mut row = Row::new(Section::Sessions, title.clone(), selection);
                row.detail = Some(self.identity.name.clone());
                rows.push(row);
            }
            if browsing_sessions || (!panes && !activity) {
                continue;
            }
            for tab in &view.windows {
                let tab_title = label(&tab.label, &tab.window_id);
                if panes {
                    let mut row = Row::new(
                        Section::Panes,
                        tab_title.clone(),
                        jump(Some(&tab.window_id), None, None),
                    );
                    row.detail = Some(format!("{title} · {}", self.identity.name));
                    rows.push(row);
                }
                for block in tab.layers.iter().flat_map(|l| &l.blocks) {
                    let records = state.pane_activity(&block.block_id);
                    let wait = self.activity.pane_wait(&block.block_id, records, now);
                    if panes {
                        let terminal_title = state.pane_title(block);
                        let name = label(&block.label, &terminal_title);
                        let name = label(&name, &block.block_id);
                        let mut context = format!("{} · {tab_title} · {title}", self.identity.name);
                        for label in [
                            (terminal_title != name).then_some(terminal_title.as_str()),
                            state.pane_program(block),
                            state.pane_cwd(block),
                        ]
                        .into_iter()
                        .flatten()
                        .filter(|label| !label.is_empty())
                        {
                            context.push_str(" · ");
                            context.push_str(label);
                        }
                        let detail = match wait {
                            Some(wait) => {
                                format!("{} · {context}", activity::wait_label(wait))
                            }
                            None => context,
                        };
                        let mut row = Row::new(
                            Section::Panes,
                            name,
                            jump(Some(&tab.window_id), Some(&block.block_id), None),
                        );
                        row.detail = Some(detail);
                        rows.push(row);
                    }
                    if activity {
                        for process in records {
                            let process_name =
                                [&process.title, &process.effective_app, &process.id]
                                    .into_iter()
                                    .find(|s| !s.is_empty())
                                    .map(String::as_str)
                                    .unwrap_or("Process");
                            let location = format!("{title} · {}", self.identity.name);
                            let detail = if process.msg.is_empty() || process.msg == process_name {
                                location
                            } else {
                                format!("{} · {location}", process.msg)
                            };
                            let mut row = Row::new(
                                Section::process(&process.state),
                                process_name.to_owned(),
                                jump(
                                    Some(&tab.window_id),
                                    Some(&block.block_id),
                                    Some(&process.id),
                                ),
                            );
                            row.detail = Some(detail);
                            row.status = Some(process.state.clone());
                            row.badge = match process.state.as_str() {
                                "blocked" => Some(
                                    wait.map_or_else(|| "Blocked".into(), activity::wait_label),
                                ),
                                "error" => Some("Error".into()),
                                "working" => {
                                    process.progress.map(|progress| format!("{progress}%"))
                                }
                                "done" => OffsetDateTime::parse(&process.updated_at, &Rfc3339)
                                    .ok()
                                    .map(|updated| since(now, updated)),
                                _ => None,
                            };
                            rows.push(row);
                        }
                    }
                }
            }
        }
    }
}
