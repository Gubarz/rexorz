//! All-session activity from Rex program-status records and terminal notification events.
use super::chrome::{ACTION_INSET, ACTION_WIDTH};
use super::{picker::Choice, *};
use crate::platform::notifications;
use gpui::{AnyWindowHandle, App, Global, WindowHandle};
use rex_api::workspace::ProgramStatus;
use rex_config::options::activity as opt;
use std::{cmp::Reverse, process::Stdio};
use time::OffsetDateTime;

mod attention;
mod delivery;
use delivery::{WindowFacts, claim_delivery, plan_deliveries};

pub(super) use attention::JUMP_BLOCKED;

/// Workspace windows invalidate the shared view when a host's records change.
pub(crate) struct ActivityChanged;
impl Global for ActivityChanged {}

#[derive(Clone, PartialEq)]
pub(super) struct Target {
    pub(super) session: String,
    pub(super) tab: String,
    pub(super) block: String,
}

pub(crate) struct NotificationTarget {
    pub(crate) tab: notifications::Tab,
    block: String,
    source: AnyWindowHandle,
    read_only: bool,
    remote: bool,
}

impl Target {
    pub(super) fn tab(session: String, tab: String) -> Self {
        Self {
            session,
            tab,
            block: String::new(),
        }
    }

    fn notification_tab(&self, socket: &std::path::Path) -> notifications::Tab {
        notifications::Tab {
            socket: socket.to_owned(),
            session: self.session.clone(),
            window: self.tab.clone(),
        }
    }
}

pub(crate) fn open_notification(note: NotificationTarget, cx: &mut App) {
    let NotificationTarget {
        tab,
        block,
        source,
        read_only,
        remote,
    } = note;
    let destination = std::iter::once(source)
        .chain(cx.windows())
        .filter_map(|handle| handle.downcast::<WorkspaceUi>())
        .find(|handle| {
            handle.read(cx).is_ok_and(|ui| {
                ui.attached_host(&tab.socket, read_only).is_some()
                    && ui
                        .pinned_tab
                        .as_ref()
                        .is_none_or(|pinned| pinned == &tab.window)
            })
        })
        .or_else(|| {
            let _lease = if remote {
                Some(
                    cx.global::<crate::workspace::hosts::RemoteHosts>()
                        .lease(&tab.socket)?,
                )
            } else {
                None
            };
            crate::workspace_window(
                tab.socket.clone(),
                Some(tab.session.clone()),
                read_only,
                None,
                cx,
            )
            .ok()
        });
    if let Some(destination) = destination {
        let _ = destination.update(cx, |ui, window, cx| {
            window.activate_window();
            if let Some(id) = ui.attached_host(&tab.socket, read_only) {
                ui.select_attached_host(id, window, cx);
            }
            ui.open_activity_target(
                Target {
                    session: tab.session,
                    tab: tab.window,
                    block,
                },
                window,
                cx,
            );
        });
    }
}

#[derive(Clone, PartialEq)]
struct Row {
    target: Target,
    session_name: String,
    tab_name: Option<String>,
    pane_name: String,
    record: ProgramStatus,
    mirrors_task: bool,
}

impl Row {
    fn summary(&self) -> String {
        let detail = if self.record.msg.is_empty() {
            &self.record.state
        } else {
            &self.record.msg
        };
        [&self.record.title, &self.record.effective_app]
            .into_iter()
            .find(|name| !name.is_empty())
            .filter(|name| !name.eq_ignore_ascii_case(&self.pane_name))
            .map_or_else(|| detail.clone(), |name| format!("{name} · {detail}"))
    }
}

#[derive(Default)]
pub(super) struct Activity {
    pub(super) open: bool,
    status_only: bool,
    pane: Option<String>,
    collapsed: HashSet<String>,
    manual_unread: HashSet<String>,
    unread: HashSet<String>,
    records: HashMap<(String, String), ProgramStatus>,
    latest_rows: Vec<Row>,
    blocked_since: HashMap<(String, String), OffsetDateTime>,
    clock: Option<gpui::Task<()>>,
    initialized: bool,
    last_seen_tab: Option<String>,
    pub(super) last_event: u64,
    pending_focus: Option<Target>,
}

#[derive(Clone, PartialEq)]
pub(super) struct Filter {
    open: bool,
    status_only: bool,
    pane: Option<String>,
}

#[derive(Clone, Copy)]
enum ActivityDestination {
    Window(WindowHandle<WorkspaceUi>, HostId),
    Host(HostId),
}

struct ConnectedWorkspace {
    name: String,
    destination: ActivityDestination,
    rows: Vec<(Row, Option<u64>)>,
}

pub(super) fn wait_label(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("Waiting {seconds}s"),
        60..=3599 => format!("Waiting {}m", seconds / 60),
        3600..=86_399 => format!("Waiting {}h {}m", seconds / 3600, seconds / 60 % 60),
        _ => format!("Waiting {}d", seconds / 86_400),
    }
}

fn status_option(state: &str) -> Option<&'static str> {
    match state {
        "blocked" => Some(opt::BLOCKED),
        "error" => Some(opt::ERROR),
        "working" => Some(opt::WORKING),
        "done" => Some(opt::DONE),
        _ => None,
    }
}

fn priority(state: &str) -> u8 {
    match state {
        "blocked" => 0,
        "error" => 1,
        "working" => 2,
        "done" => 3,
        _ => 4,
    }
}

fn rows(state: &WorkspaceState, prefer_generated: bool) -> Vec<Row> {
    let mut result = Vec::new();
    for (si, session) in state.sessions.iter().enumerate() {
        let Some(view) = state.session_view(&session.session_id) else {
            continue;
        };
        for tab in &view.windows {
            for block in tab.layers.iter().flat_map(|layer| &layer.blocks) {
                let records = state.pane_activity(&block.block_id);
                if records.is_empty() {
                    continue;
                }
                let pane_name = label(&state.display_title(block, prefer_generated), "Terminal");
                let question_parents = attention::question_parents(records);
                for record in records {
                    result.push(Row {
                        target: Target {
                            session: session.session_id.clone(),
                            tab: tab.window_id.clone(),
                            block: block.block_id.clone(),
                        },
                        session_name: label(&session.label, &format!("Session {}", si + 1)),
                        tab_name: tab.custom_label().map(str::to_owned),
                        pane_name: pane_name.clone(),
                        record: record.clone(),
                        // Some programs repeat a named task's status in their root record.
                        mirrors_task: record.state == "working"
                            && question_parents
                                .contains(&(record.effective_app.as_str(), record.id.as_str()))
                            || record.id.is_empty()
                                && records.iter().any(|task| {
                                    !task.id.is_empty()
                                        && task.effective_app == record.effective_app
                                        && task.state == record.state
                                        && task.kind == record.kind
                                        && task.title == record.title
                                        && task.msg == record.msg
                                        && task.progress == record.progress
                                }),
                    });
                }
            }
        }
    }
    result
}

#[derive(Default)]
struct Effects {
    seen: Vec<(String, String)>,
    alerts: Vec<Row>,
    sounds: Vec<Row>,
}

impl Activity {
    pub(super) fn pause_clock(&mut self) {
        self.clock = None;
    }

    pub(super) fn follow_view(&mut self, previous: &Self) {
        self.status_only = previous.status_only;
        self.open = previous.open;
    }

    fn observe(
        &mut self,
        rows: &[Row],
        tabs: &HashSet<String>,
        seen: Option<String>,
        prefs: &Preferences,
    ) -> Effects {
        self.unread.clear();
        self.manual_unread.retain(|id| tabs.contains(id));
        if seen != self.last_seen_tab
            && let Some(id) = &seen
        {
            self.unread.remove(id);
            self.manual_unread.remove(id);
        }
        let mut next = HashMap::new();
        let mut effects = Effects::default();
        for row in rows {
            let record = &row.record;
            let key = (row.target.block.clone(), record.id.clone());
            let previous = self.records.get(&key);
            let changed = previous.is_none_or(|old| {
                (old.state.as_str(), old.msg.as_str())
                    != (record.state.as_str(), record.msg.as_str())
            });
            let enabled = status_option(&record.state).is_some_and(|id| prefs.flag(id));
            let ledger_key = format!("{}:{}", row.target.block, record.id);
            let unseen = prefs.activity_unseen(&ledger_key, &record.updated_at);
            let active = Some(&row.target.tab) == seen.as_ref();
            if active && unseen && record.state != "working" {
                effects.seen.push((ledger_key, record.updated_at.clone()));
            }
            if enabled && !prefs.activity.muted_tabs.contains(&row.target.tab) {
                if !active
                    && (unseen || self.manual_unread.contains(&row.target.tab))
                    && matches!(record.state.as_str(), "blocked" | "error" | "done")
                {
                    self.unread.insert(row.target.tab.clone());
                }
                if changed && self.initialized && !row.mirrors_task {
                    if !active
                        && prefs.flag(opt::NATIVE)
                        && status_option(&record.state)
                            .is_some_and(|id| prefs.activity.activity_channel(id, "system"))
                    {
                        effects.alerts.push(row.clone());
                    }
                    if prefs.flag(opt::SOUND)
                        && status_option(&record.state)
                            .is_some_and(|id| prefs.activity.activity_channel(id, "sound"))
                        && matches!(record.state.as_str(), "blocked" | "error" | "done")
                    {
                        effects.sounds.push(row.clone());
                    }
                }
            }
            next.insert(key, record.clone());
        }
        self.last_seen_tab = seen;
        self.records = next;
        self.initialized = true;
        effects
    }

    fn visible(&self, row: &Row, prefs: &Preferences) -> bool {
        self.pane.as_ref().is_none_or(|id| id == &row.target.block)
            && Self::record_visible(row, prefs)
    }

    fn record_visible(row: &Row, prefs: &Preferences) -> bool {
        !row.mirrors_task
            && status_option(&row.record.state).map_or_else(
                || {
                    prefs.flag(opt::IDLE)
                        || prefs.activity_unseen(
                            &format!("{}:{}", row.target.block, row.record.id),
                            &row.record.updated_at,
                        )
                },
                |id| prefs.flag(id),
            )
    }
}

impl Activity {
    fn capture(&mut self, rows: &[Row]) -> bool {
        if self.latest_rows == rows {
            return false;
        }
        let now = OffsetDateTime::now_utc();
        self.blocked_since = rows
            .iter()
            .filter(|row| row.record.state == "blocked")
            .map(|row| {
                let key = (row.target.block.clone(), row.record.id.clone());
                let start = attention::blocked_at(&row.record).unwrap_or(now).min(now);
                (key, start)
            })
            .collect();
        self.latest_rows = rows.to_vec();
        true
    }

    fn waiting(&self, row: &Row, now: OffsetDateTime) -> Option<u64> {
        if self.blocked_since.is_empty() {
            return None;
        }
        self.blocked_since
            .get(&(row.target.block.clone(), row.record.id.clone()))
            .map(|start| (now - *start).whole_seconds().max(0) as u64)
    }

    pub(super) fn pane_wait(
        &self,
        block: &str,
        records: &[ProgramStatus],
        now: OffsetDateTime,
    ) -> Option<u64> {
        records
            .iter()
            .filter(|record| record.state == "blocked")
            .filter_map(|record| {
                self.blocked_since
                    .get(&(block.to_owned(), record.id.clone()))
                    .copied()
                    .or_else(|| attention::blocked_at(record))
            })
            .min()
            .map(|start| (now - start).whole_seconds().max(0) as u64)
    }

    pub(super) fn disconnected(&mut self, cx: &mut Context<WorkspaceUi>) {
        self.capture(&[]);
        cx.update_global::<ActivityChanged, _>(|_, _| ());
    }

    pub(super) fn tab_has_unseen_activity(&self, tab: &str) -> bool {
        self.manual_unread.contains(tab) || self.unread.contains(tab)
    }
}

impl WorkspaceUi {
    pub(super) fn connected_host_windows<'a>(
        &self,
        current: gpui::WindowId,
        cx: &'a App,
    ) -> Vec<(WindowHandle<Self>, &'a Self)> {
        let identity = |socket: &std::path::Path| {
            cx.global::<crate::workspace::hosts::RemoteHosts>()
                .lease(socket)
                .and_then(|host| rex_client::remote::hosts::desktop_address(host.endpoint()).ok())
                .map_or_else(|| socket.to_owned(), PathBuf::from)
        };
        let mut hosts: HashSet<_> = self
            .host_connections()
            .map(|host| identity(&host.identity.socket))
            .collect();
        let mut candidates: Vec<_> = cx
            .windows()
            .into_iter()
            .filter(|handle| handle.window_id() != current)
            .filter_map(|handle| handle.downcast::<Self>())
            .filter_map(|handle| {
                let other = handle.read(cx).ok()?;
                (other.connection.session.commands.is_some() && other.pinned_tab.is_none())
                    .then_some((handle, other))
            })
            .collect();
        candidates.sort_unstable_by_key(|(handle, ui)| {
            (
                ui.connection.identity.read_only,
                handle.window_id().as_u64(),
            )
        });
        candidates.retain(|(_, ui)| hosts.insert(identity(&ui.connection.identity.socket)));
        candidates
    }

    fn connected_workspaces(
        &self,
        current: AnyWindowHandle,
        prefs: &Preferences,
        now: OffsetDateTime,
        cx: &App,
    ) -> Vec<ConnectedWorkspace> {
        self.connected_host_windows(current.window_id(), cx)
            .into_iter()
            .map(|(handle, other)| {
                let rows = if self.connection.activity.pane.is_none() {
                    other
                        .connection
                        .activity
                        .latest_rows
                        .iter()
                        .filter(|row| self.connection.activity.visible(row, prefs))
                        .map(|row| (row.clone(), other.connection.activity.waiting(row, now)))
                        .collect()
                } else {
                    Vec::new()
                };
                ConnectedWorkspace {
                    name: other.connection.identity.name.clone(),
                    destination: ActivityDestination::Window(handle, other.connection.identity.id),
                    rows,
                }
            })
            .chain(
                self.hosts
                    .iter()
                    .filter(|_| self.connection.activity.status_only)
                    .map(|host| ConnectedWorkspace {
                        name: host.identity.name.clone(),
                        destination: ActivityDestination::Host(host.identity.id),
                        rows: if self.connection.activity.pane.is_none() {
                            host.activity
                                .latest_rows
                                .iter()
                                .filter(|row| self.connection.activity.visible(row, prefs))
                                .map(|row| (row.clone(), host.activity.waiting(row, now)))
                                .collect()
                        } else {
                            Vec::new()
                        },
                    }),
            )
            .collect()
    }

    pub(super) fn open_other_activity(
        handle: WindowHandle<Self>,
        host: HostId,
        target: Option<Target>,
        cx: &mut App,
    ) {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |ui, window, cx| {
                ui.select_attached_host(host, window, cx);
                if ui.connection.identity.id != host {
                    return;
                }
                window.activate_window();
                cx.activate(true);
                if let Some(target) = target {
                    ui.open_activity_target(target, window, cx);
                }
                ui.focus_terminal(window, cx);
            });
        });
    }

    pub(super) fn activity_counts(&self, cx: &App) -> (usize, usize) {
        let prefs = cx.global::<Preferences>();
        let mut working = 0usize;
        let mut attention = 0usize;
        for row in self
            .host_connections()
            .flat_map(|host| &host.activity.latest_rows)
        {
            if !Activity::record_visible(row, prefs) {
                continue;
            }
            match row.record.state.as_str() {
                "working" => working += 1,
                "blocked" | "error" => attention += 1,
                _ => {}
            }
        }
        (working, attention)
    }

    fn session_status<'a>(
        host: &'a HostConnection,
        prefs: &Preferences,
        now: OffsetDateTime,
    ) -> HashMap<&'a str, SessionStatus<'a>> {
        let mut sessions = HashMap::<_, SessionStatus<'_>>::new();
        for row in &host.activity.latest_rows {
            if !host.activity.visible(row, prefs) {
                continue;
            }
            let summary = sessions.entry(row.target.session.as_str()).or_default();
            match row.record.state.as_str() {
                "working" => summary.working += 1,
                "blocked" | "error" => summary.attention += 1,
                _ => {}
            }
            let wait = host.activity.waiting(row, now);
            let rank = (priority(&row.record.state), Reverse(wait));
            if summary.best.is_none_or(|(cur, cur_wait)| {
                rank < (priority(&cur.record.state), Reverse(cur_wait))
            }) {
                summary.best = Some((row, wait));
            }
        }
        sessions
    }

    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.navigation_history.cancel_step();
        let prefs = cx.global::<Preferences>();
        let show = !(prefs.window.sidebar_visible || self.connection.activity.open);
        self.connection.activity.open = false;
        self.save_preference(Change::SidebarVisible(show), cx);
        self.record_navigation();
        cx.notify();
    }

    pub(super) fn open_sidebar_for_pane_drop(&mut self, cx: &mut Context<Self>) {
        self.navigation_history.cancel_step();
        self.connection.activity.status_only = false;
        self.connection.activity.pane = None;
        let prefs = cx.global::<Preferences>();
        self.connection.activity.open = false;
        if !prefs.window.sidebar_visible {
            self.save_preference(Change::SidebarVisible(true), cx);
        }
        self.record_navigation();
        cx.notify();
    }

    pub(super) fn open_activity_status(
        &mut self,
        id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !opt::is_status(id) {
            return false;
        }
        self.open_sheet(Sheet::ActivityStatus(id), String::new(), window, cx);
        true
    }

    pub(super) fn can_activity_action(&self, action: &str, _args: &Value) -> Option<bool> {
        Some(match action {
            "session.expand" | "session.collapse" | "session.collapse_others" => {
                self.connection.session.state.as_ref()?.view.is_some()
            }
            "client.tab.mute" | "client.tab.unread" => self.tab().is_some(),
            "pane.view_activity" => self.active_id().is_some(),
            JUMP_BLOCKED => true,
            "client.sidebar.activity.toggle"
            | "client.sidebar.activity.by_priority"
            | "client.sidebar.activity.by_session"
            | "client.sidebar.filter.focus" => self.connection.session.state.is_some(),
            _ => return None,
        })
    }

    pub(super) fn perform_activity_action(
        &mut self,
        action: &str,
        _args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if action == JUMP_BLOCKED {
            self.jump_to_oldest_blocked(window, cx);
            return true;
        }
        if matches!(
            action,
            "session.expand"
                | "session.collapse"
                | "session.collapse_others"
                | "pane.view_activity"
                | "client.sidebar.activity.toggle"
                | "client.sidebar.activity.by_priority"
                | "client.sidebar.activity.by_session"
                | "client.sidebar.filter.focus"
        ) {
            self.navigation_history.cancel_step();
        }
        match action {
            "session.expand" | "session.collapse" | "session.collapse_others" => {
                let Some(state) = &self.connection.session.state else {
                    return true;
                };
                let Some(view) = &state.view else { return true };
                if action == "session.collapse_others" {
                    self.connection.activity.collapsed = state
                        .sessions
                        .iter()
                        .filter(|s| s.session_id != view.session_id)
                        .map(|s| s.session_id.clone())
                        .collect();
                } else if action == "session.collapse" {
                    self.connection
                        .activity
                        .collapsed
                        .insert(view.session_id.clone());
                } else {
                    self.connection.activity.collapsed.remove(&view.session_id);
                }
                self.connection.activity.open = true;
                self.connection.activity.status_only = false;
            }
            "client.tab.mute" => {
                let group = self
                    .external_call
                    .is_none()
                    .then(|| self.selected_tab_group())
                    .flatten()
                    .map(|(_, ids)| ids);
                if let Some(ids) =
                    group.or_else(|| self.tab().map(|tab| vec![tab.window_id.clone()]))
                {
                    self.mute_tabs(ids, cx);
                }
            }
            "client.tab.unread" => {
                if let Some(id) = self.tab().map(|tab| tab.window_id.clone()) {
                    self.connection.activity.manual_unread.insert(id.clone());
                    self.connection.activity.unread.insert(id);
                }
            }
            "pane.view_activity" => {
                if Self::new_quick_switcher(cx) {
                    self.open_navigator(window, cx);
                    return true;
                }
                self.connection.activity.pane = self.active_id().map(str::to_owned);
                self.connection.activity.open = true;
                self.connection.activity.status_only = true;
            }
            "client.sidebar.activity.toggle" => {
                self.connection.activity.open |= !self.sidebar_visible;
                self.connection.activity.pane = None;
                self.connection.activity.status_only = !self.connection.activity.status_only;
            }
            "client.sidebar.activity.by_priority" | "client.sidebar.activity.by_session" => {
                let priority = action.ends_with("by_priority");
                if let Err(e) = cx
                    .global::<Preferences>()
                    .set(Change::ActivityGrouping(priority))
                {
                    self.connection_notice(Some(e.to_string()), cx);
                }
                self.connection.activity.pane = None;
                self.connection.activity.open = true;
                self.connection.activity.status_only = true;
            }
            "client.sidebar.filter.focus" => {
                self.connection.activity.open = true;
                self.connection.activity.pane = None;
                self.connection.activity.status_only = false;
                self.open_sheet(Sheet::ActivityFilter, String::new(), window, cx);
            }
            _ => return false,
        }
        self.update_activity(window, cx);
        self.record_navigation();
        cx.notify();
        true
    }

    pub(super) fn tab_activity_label(
        host: &HostConnection,
        tab: &WorkspaceWindow,
        c: Chrome,
        cx: &App,
    ) -> Option<(gpui::AnyElement, Option<gpui::AnyElement>)> {
        let prefs = cx.global::<Preferences>();
        if prefs.activity.muted_tabs.contains(&tab.window_id) {
            return Some((
                div()
                    .flex_shrink_0()
                    .text_size(px(11.))
                    .text_color(rgb(c.muted))
                    .child("Muted")
                    .into_any_element(),
                None,
            ));
        }
        if host.activity.manual_unread.contains(&tab.window_id) {
            return Some((activity_dot(c.text, None), None));
        }
        if !prefs.flag(opt::TABS) {
            return None;
        }
        let state = host.session.state.as_ref()?;
        let record = tab
            .layers
            .iter()
            .flat_map(|l| &l.blocks)
            .flat_map(|b| state.pane_activity(&b.block_id))
            .filter(|r| {
                status_option(&r.state).is_some_and(|key| {
                    prefs.flag(key) && prefs.activity.activity_channel(key, "tabs")
                })
            })
            .min_by_key(|r| priority(&r.state))?;
        let color = status_color(&record.state, c);
        Some(tab_activity_badge(color, record, prefs))
    }

    pub(super) fn update_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_host_activity(true, window, cx);
        self.sync_activity_badge(window, cx);
    }

    pub(super) fn refresh_all_activity(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for index in 0..self.hosts.len() {
            std::mem::swap(&mut self.connection, &mut self.hosts[index]);
            self.update_host_activity(false, window, cx);
            std::mem::swap(&mut self.connection, &mut self.hosts[index]);
        }
        self.update_activity(window, cx);
    }

    pub(super) fn update_host_activity(
        &mut self,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = &self.connection.session.state else {
            return;
        };
        self.connection.activity.collapsed.retain(|id| {
            state
                .sessions
                .iter()
                .any(|session| session.session_id == *id)
        });
        let prefer_generated = cx
            .global::<Preferences>()
            .flag(rex_config::options::terminal::PREFER_GENERATED);
        let entries = rows(state, prefer_generated);
        if self.connection.activity.capture(&entries) || !self.connection.activity.initialized {
            cx.update_global::<ActivityChanged, _>(|_, _| ());
        }
        let waiting = active
            && (self.connection.activity.status_only
                || !self.connection.activity.blocked_since.is_empty());
        if waiting && self.connection.activity.clock.is_none() {
            self.connection.activity.clock = Some(cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    if weak
                        .update(cx, |ui, cx| {
                            if ui.sidebar || ui.connection.activity.open {
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        } else if !waiting {
            self.connection.activity.clock = None;
        }
        let tabs: HashSet<_> = state
            .sessions
            .iter()
            .filter_map(|s| state.session_view(&s.session_id))
            .flat_map(|v| &v.windows)
            .map(|t| t.window_id.clone())
            .collect();
        let active_tab = self
            .tab()
            .filter(|_| active && window.is_window_active())
            .zip(state.view.as_ref())
            .map(|(tab, view)| Target::tab(view.session_id.clone(), tab.window_id.clone()));
        let previous_tab = self.connection.activity.last_seen_tab.clone();
        let prefs = cx.global::<Preferences>();
        let effects = self.connection.activity.observe(
            &entries,
            &tabs,
            active_tab.as_ref().map(|tab| tab.tab.clone()),
            prefs,
        );
        let visible = cx
            .active_window()
            .and_then(|handle| handle.downcast::<Self>())
            .and_then(|handle| handle.read(cx).ok())
            .filter(|ui| ui.connection.identity.socket == self.connection.identity.socket)
            .and_then(|ui| ui.tab())
            .map(|tab| tab.window_id.as_str());
        let volume = prefs.integer(opt::VOLUME);
        let delivery = plan_deliveries(
            effects,
            WindowFacts {
                active: active_tab,
                previous: previous_tab.as_deref(),
                visible,
            },
            &self.connection.identity.socket,
            &self.connection.identity.name,
            volume,
        );
        if let Some(tab) = delivery.clear_alert {
            notifications::seen(tab.notification_tab(&self.connection.identity.socket), cx);
        }
        if !delivery.seen.is_empty()
            && let Err(e) = cx.global::<Preferences>().mark_seen(delivery.seen)
        {
            self.connection.session.notice = Some(format!("Could not save seen activity: {e}"));
        }
        for alert in delivery.alerts {
            if claim_delivery(alert.key) {
                self.notify_activity(
                    alert.title,
                    alert.body,
                    alert.target,
                    notifications::Kind::Activity {
                        urgent: alert.urgent,
                    },
                    window,
                    cx,
                );
            }
        }
        for sound in delivery.sounds {
            if claim_delivery(sound.key) {
                play_sound(&sound.state, sound.volume);
            }
        }
    }

    pub(super) fn sync_activity_badge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefs = cx.global::<Preferences>();
        let badge = if prefs.flag(opt::BADGE) {
            self.host_connections()
                .map(|host| {
                    host.activity
                        .latest_rows
                        .iter()
                        .filter(|row| {
                            host.activity.unread.contains(&row.target.tab)
                                && matches!(row.record.state.as_str(), "blocked" | "error" | "done")
                                && status_option(&row.record.state).is_some_and(|id| {
                                    prefs.flag(id) && prefs.activity.activity_channel(id, "badge")
                                })
                        })
                        .map(|row| &row.target.tab)
                        .collect::<HashSet<_>>()
                        .len()
                })
                .sum()
        } else {
            0
        };
        if self.last_badge != badge {
            self.last_badge = badge;
            window.set_window_title(&if badge == 0 {
                "Rexorz".into()
            } else {
                format!("Rexorz ({badge})")
            });
            publish_badge(badge);
        }
    }

    pub(super) fn notify_terminal_events(
        &mut self,
        notifications: Vec<rex_api::workspace::DesktopNotification>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = &self.connection.session.state else {
            return;
        };
        let prefs = cx.global::<Preferences>();
        let mut alerts = Vec::new();
        // Sequence numbers belong to each control connection. Only one connected
        // window per server delivers OSC alerts, even when the text repeats.
        let deliver_terminal_alerts = prefs.flag(opt::TERMINAL)
            && !cx.windows().into_iter().any(|handle| {
                handle.window_id().as_u64() < window.window_handle().window_id().as_u64()
                    && handle
                        .downcast::<Self>()
                        .and_then(|other| other.read(cx).ok())
                        .is_some_and(|other| {
                            other.host_connections().any(|host| {
                                host.session.commands.is_some()
                                    && host.identity.socket == self.connection.identity.socket
                            })
                        })
            });
        for event in notifications {
            if event.seq <= self.connection.activity.last_event {
                continue;
            }
            self.connection.activity.last_event = event.seq;
            if !deliver_terminal_alerts {
                continue;
            }
            let target = state.session_view(&event.session).and_then(|v| {
                v.windows.iter().find(|w| {
                    w.layers
                        .iter()
                        .flat_map(|l| &l.blocks)
                        .any(|b| b.block_id == event.block)
                })
            });
            if let Some(tab) = target
                && !prefs.activity.muted_tabs.contains(&tab.window_id)
            {
                alerts.push((
                    label(&event.title, "Rexorz"),
                    event.body,
                    Target {
                        session: event.session,
                        tab: tab.window_id.clone(),
                        block: event.block,
                    },
                ));
            }
        }
        for (title, body, target) in alerts {
            self.notify_activity(
                title,
                body,
                target,
                notifications::Kind::Terminal,
                window,
                cx,
            );
        }
    }

    fn notify_activity(
        &self,
        title: String,
        body: String,
        target: Target,
        kind: notifications::Kind,
        window: &Window,
        cx: &mut App,
    ) {
        notifications::send(
            title,
            body,
            kind,
            NotificationTarget {
                tab: target.notification_tab(&self.connection.identity.socket),
                block: target.block,
                source: window.window_handle(),
                read_only: self.connection.identity.read_only,
                remote: cx
                    .global::<crate::workspace::hosts::RemoteHosts>()
                    .lease(&self.connection.identity.socket)
                    .is_some(),
            },
            cx,
        );
    }

    pub(super) fn open_activity_target(
        &mut self,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
            .is_none_or(|v| v.session_id != target.session)
        {
            self.connection.activity.pending_focus = Some(target.clone());
            self.send(WorkspaceAction::SelectSession(target.session), cx);
            return;
        }
        self.connection.activity.pending_focus = None;
        self.choose_tab(target.tab, window, cx);
        if !target.block.is_empty() {
            if self.connection.identity.read_only {
                self.connection.session.observer_pane = Some(target.block);
                self.reconcile(window, cx);
            } else {
                self.send(WorkspaceAction::FocusBlock(target.block), cx);
            }
        }
    }

    pub(super) fn finish_activity_selection(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) = self.connection.activity.pending_focus.clone()
            && self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|s| s.view.as_ref())
                .is_some_and(|v| v.session_id == target.session)
        {
            self.open_activity_target(target, window, cx);
        }
    }

    pub(super) fn activity_tab_rows(&self, cx: &App) -> Vec<Choice> {
        let mut result = Vec::new();
        let Some(state) = &self.connection.session.state else {
            return result;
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
                let detail = details.join(" · ");
                result.push(Choice {
                    title: format!("{title} · {detail}"),
                    action: String::new(),
                    args: json!({
                        "session": session.session_id,
                        "tab": tab.window_id,
                        "display": {"title":title, "detail":detail},
                    }),
                });
            }
        }
        result
    }

    pub(super) fn pick_activity_tab(
        &mut self,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let (Some(session), Some(tab)) = (args["session"].as_str(), args["tab"].as_str()) {
            self.open_activity_target(
                Target {
                    session: session.into(),
                    tab: tab.into(),
                    block: String::new(),
                },
                window,
                cx,
            );
        }
    }

    fn sidebar_hosts(&self, cx: &App) -> Vec<&HostConnection> {
        let mut hosts: Vec<_> = self.host_connections().collect();
        let catalog = cx.global::<crate::workspace::hosts::RemoteHosts>();
        hosts.sort_by_key(|host| {
            let rank = catalog
                .saved_host(&host.identity.canonical_key)
                .and_then(|saved| catalog.saved.iter().position(|entry| entry.id == saved.id));
            (
                !host.identity.is_local(),
                rank.unwrap_or(usize::MAX),
                host.identity.id.0,
            )
        });
        hosts
    }

    pub(super) fn tab_destinations(&self, across: bool, cx: &App) -> Vec<(HostId, &str, &str)> {
        let mut tabs = Vec::new();
        if !across {
            if let Some(view) = self
                .connection
                .session
                .state
                .as_ref()
                .and_then(|s| s.view.as_ref())
            {
                for tab in &view.windows {
                    if !self.shows_tab(&view.session_id, &tab.window_id) {
                        continue;
                    }
                    tabs.push((
                        self.connection.identity.id,
                        view.session_id.as_str(),
                        tab.window_id.as_str(),
                    ));
                }
            }
            return tabs;
        }
        for host in self.sidebar_hosts(cx) {
            if host.collapsed
                || host.session.commands.is_none()
                || (self.external_call.is_some() && host.identity.id != self.connection.identity.id)
            {
                continue;
            }
            let Some(state) = &host.session.state else {
                continue;
            };
            for session in &state.sessions {
                if !host.activity.collapsed.contains(&session.session_id)
                    && let Some(view) = state.session_view(&session.session_id)
                {
                    for tab in &view.windows {
                        tabs.push((
                            host.identity.id,
                            view.session_id.as_str(),
                            tab.window_id.as_str(),
                        ));
                    }
                }
            }
        }
        tabs
    }

    pub(super) fn activity_sidebar(
        &self,
        c: Chrome,
        current: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let inset = px(if cx.global::<Preferences>().window.sidebar_width < 160 {
            4.
        } else {
            8.
        });
        let session_padding = inset + px(ACTION_INSET);
        let mut list = div()
            .id("activity-sidebar")
            .relative()
            .when(!self.connection.activity.status_only, |list| {
                list.child(self.floating_tab_region(1, c))
            })
            .text_size(px(super::chrome::sidebar_text_size(
                cx.global::<Preferences>(),
            )))
            .size_full()
            .px(inset)
            .py(px(4.))
            .min_h_0()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .gap(px(3.))
            .text_color(rgb(c.text))
            .child(
                div()
                    .flex()
                    .items_center()
                    .pr(px(ACTION_INSET))
                    .child(div().flex_1().min_w_0().truncate().child(
                        if self.connection.activity.status_only {
                            "Activity"
                        } else {
                            "Sessions"
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_shrink_0()
                            .gap(px(2.))
                            .child(self.action_button(
                                "Filter Tabs",
                                "",
                                "client.sidebar.filter.focus",
                                c,
                                cx,
                            ))
                            .child(self.action_button(
                                if self.connection.activity.status_only {
                                    "Show Sessions"
                                } else {
                                    "Show Activity"
                                },
                                "◉",
                                "client.sidebar.activity.toggle",
                                c,
                                cx,
                            )),
                    ),
            );
        let prefs = cx.global::<Preferences>();
        let now = OffsetDateTime::now_utc();
        let mut connected = self.connected_workspaces(current, prefs, now, cx);
        if self.connection.activity.status_only {
            let show_host = !connected.is_empty() && self.connection.activity.pane.is_none();
            let own = self
                .connection
                .activity
                .latest_rows
                .iter()
                .filter(|row| self.connection.activity.visible(row, prefs))
                .map(|row| {
                    (
                        row.clone(),
                        self.connection.activity.waiting(row, now),
                        &self.connection.identity.name,
                        None,
                    )
                });
            let remote = connected.iter_mut().flat_map(|other| {
                let host = &other.name;
                let destination = Some(other.destination);
                other
                    .rows
                    .drain(..)
                    .map(move |(row, waiting)| (row, waiting, host, destination))
            });
            let mut entries: Vec<_> = own.chain(remote).collect();
            if prefs.activity.activity_by_priority {
                entries.sort_by_key(|(row, waiting, _, _)| {
                    (priority(&row.record.state), Reverse(*waiting))
                });
            }
            let mut group = String::new();
            if entries.is_empty() {
                list = list.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_color(rgb(c.muted))
                        .child("No activity"),
                );
            }
            for (i, (row, waiting, host, destination)) in entries.into_iter().enumerate() {
                let header = if prefs.activity.activity_by_priority {
                    row.record.state.clone()
                } else if show_host {
                    format!("{host} · {}", row.session_name)
                } else {
                    row.session_name.clone()
                };
                if header != group {
                    group = header;
                    list = list.child(
                        div()
                            .px_2()
                            .pt_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(group.clone()),
                    );
                }
                let message = row.summary();
                let location = prefs.activity.activity_by_priority.then(|| {
                    if show_host {
                        format!("{host} · {}", row.session_name)
                    } else {
                        row.session_name
                    }
                });
                let tab_name = row.tab_name.filter(|name| name != &row.pane_name);
                let location = match (tab_name, location) {
                    (Some(tab), Some(location)) => Some(format!("{tab} · {location}")),
                    (tab, location) => tab.or(location),
                };
                let target = row.target;
                list = list.child(
                    div()
                        .id(("activity-record", i))
                        .px_2()
                        .py_1()
                        .rounded(px(4.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(rgb(c.hover)))
                        .child(div().truncate().child(row.pane_name))
                        .child(div().text_color(rgb(c.muted)).child(message))
                        .when_some(location, |row, location| {
                            row.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(c.muted))
                                    .truncate()
                                    .child(location),
                            )
                        })
                        .when_some(waiting, |row, seconds| {
                            row.child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(c.muted))
                                    .child(wait_label(seconds)),
                            )
                        })
                        .on_click(cx.listener(move |ui, _, w, cx| {
                            ui.route_activity_target(destination, target.clone(), w, cx);
                        })),
                );
            }
        } else {
            if !connected.is_empty() {
                list = list.child(
                    div()
                        .px_2()
                        .pt_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Connected hosts"),
                );
                for (index, peer) in connected.into_iter().enumerate() {
                    let ActivityDestination::Window(handle, host) = peer.destination else {
                        continue;
                    };
                    let badge = host_status_pill(&peer.rows, c);
                    list = list.child(
                        div()
                            .id(("connected-host", index))
                            .cursor_pointer()
                            .px_2()
                            .py_1()
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .hover(move |s| s.bg(rgb(c.hover)))
                            .child(div().min_w_0().truncate().child(peer.name))
                            .children(badge)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                Self::open_other_activity(handle, host, None, cx)
                            })),
                    );
                }
            }
            let saved_hosts = self.saved_host_rows(c, cx);
            let centers =
                std::rc::Rc::new(std::cell::RefCell::new(HashMap::<String, Pixels>::new()));
            let can_reorder = !self.connection.identity.read_only
                && self.connection.session.commands.is_some()
                && self.pinned_tab.is_none()
                && self
                    .connection
                    .session
                    .state
                    .as_ref()
                    .is_some_and(|state| state.sessions.len() > 1);
            for host in self.sidebar_hosts(cx) {
                let status = Self::session_status(host, cx.global::<Preferences>(), now);
                let host_id = host.identity.id;
                let active = self.connection.identity.id == host_id;
                let mut section = div()
                    .id(("host-sessions", host_id.0))
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(4.))
                    .pt(px(4.))
                    .child(self.host_heading(host, c, cx));
                if let Some(state) = host.session.state.as_ref().filter(|_| !host.collapsed) {
                    let new_session = super::activity_hosts::SidebarHostAction::NewSession;
                    if state.sessions.is_empty()
                        && self.can_use_sidebar_host_action(host, new_session)
                    {
                        section = section.child(
                            div()
                                .id(("empty-host-new-session", host_id.0))
                                .px_2()
                                .py_1()
                                .rounded(px(4.))
                                .cursor_pointer()
                                .hover(move |style| style.bg(rgb(c.hover)))
                                .child("＋  New Session")
                                .on_click(cx.listener(move |ui, _, window, cx| {
                                    ui.use_sidebar_host_action(host_id, new_session, window, cx);
                                })),
                        );
                    }
                    for (i, s) in state.sessions.iter().enumerate() {
                        let id = s.session_id.clone();
                        let collapsed = host.activity.collapsed.contains(&id);
                        let title = label(&s.label, &format!("Session {}", i + 1));
                        let current_session = active
                            && state
                                .view
                                .as_ref()
                                .is_some_and(|view| view.session_id == id);
                        let status_pill = status.get(id.as_str()).and_then(|status| status.pill(c));
                        section = section.child(
                            div()
                                .id(gpui::SharedString::from(id.clone()))
                                .mx(-inset)
                                .px(session_padding)
                                .when(status_pill.is_some(), |row| {
                                    // Align the dot above the tab dot, before the close button.
                                    row.pr(session_padding + px(ACTION_WIDTH + 4.))
                                })
                                .h(px(29.))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(current_session, |row| {
                                    row.bg(rgb(super::chrome::blend(c.panel, c.accent, 0.18)))
                                })
                                .when(!current_session, |row| {
                                    row.hover(move |r| r.bg(rgb(c.hover)))
                                })
                                .child(div().text_color(rgb(c.muted)).child(
                                    super::chrome::line_icon(if collapsed {
                                        &[&[(5, 4), (9, 8), (5, 12)]]
                                    } else {
                                        &[&[(3, 6), (7, 10), (11, 6)]]
                                    }),
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .line_clamp(1)
                                        .text_ellipsis()
                                        .when(current_session, |name| {
                                            name.font_weight(FontWeight::SEMIBOLD)
                                        })
                                        .child(title.clone()),
                                )
                                .children(status_pill)
                                .when(active && can_reorder, |row| {
                                    let centers = centers.clone();
                                    let id = id.clone();
                                    row.relative().child(
                                        canvas(
                                            move |bounds, _, _| {
                                                centers
                                                    .borrow_mut()
                                                    .insert(id.clone(), bounds.center().y);
                                            },
                                            |_, (), _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                })
                                .when(active, |row| {
                                    let row = self.draggable_session(
                                        row,
                                        &id,
                                        &title,
                                        current.window_id(),
                                        cx,
                                    );
                                    let row = self.tab_session_drop_target(row, &id, cx);
                                    self.with_context_menu(
                                        row,
                                        super::context_menu::MenuTarget::Session(id.clone()),
                                        cx,
                                    )
                                })
                                .on_click(cx.listener(move |ui, _, window, cx| {
                                    if ui.connection.identity.id != host_id {
                                        ui.select_attached_host(host_id, window, cx);
                                        if ui.connection.identity.id != host_id {
                                            return;
                                        }
                                        if ui
                                            .connection
                                            .session
                                            .state
                                            .as_ref()
                                            .and_then(|state| state.view.as_ref())
                                            .is_none_or(|view| view.session_id != id)
                                        {
                                            ui.send(WorkspaceAction::SelectSession(id.clone()), cx);
                                        }
                                    } else if !ui.connection.activity.collapsed.remove(&id) {
                                        ui.connection.activity.collapsed.insert(id.clone());
                                    }
                                    cx.notify();
                                })),
                        );
                        if collapsed {
                            continue;
                        }
                        if let Some(view) = state.session_view(&s.session_id) {
                            section = section.child(self.tabs(host, Some(view), c, true, cx));
                        }
                    }
                }
                list = list.child(section);
            }
            list = list.children(saved_hosts);
            if can_reorder {
                list = list.on_drop(cx.listener(
                    move |ui, drag: &super::tabs::SessionDrag, window, cx| {
                        let pointer = window.mouse_position().y;
                        let before = centers
                            .borrow()
                            .iter()
                            .filter(|(_, center)| **center > pointer)
                            .min_by_key(|(_, center)| **center)
                            .map(|(id, _)| id.clone());
                        ui.drop_session_before(drag, before, window, cx);
                    },
                ));
            }
        }
        list.into_any_element()
    }
}

impl Activity {
    pub(super) fn filter(&self) -> Filter {
        Filter {
            open: self.open,
            status_only: self.status_only,
            pane: self.pane.clone(),
        }
    }

    pub(super) fn restore_filter(&mut self, filter: Filter) {
        self.open = filter.open;
        self.status_only = filter.status_only;
        self.pane = filter.pane;
    }

    pub(super) fn clear_unread(&mut self, id: &str) {
        self.unread.remove(id);
        self.manual_unread.remove(id);
    }

    pub(super) fn row_count(&self) -> usize {
        self.latest_rows.len()
    }
}

#[derive(Default)]
struct SessionStatus<'a> {
    best: Option<(&'a Row, Option<u64>)>,
    working: usize,
    attention: usize,
}

impl SessionStatus<'_> {
    fn pill(&self, c: Chrome) -> Option<gpui::AnyElement> {
        let (row, wait) = self.best?;
        let mut text = status_label(&row.record, wait);
        match row.record.state.as_str() {
            "blocked" | "error" if self.attention > 1 => {
                text.push_str(&format!(" · {} need attention", self.attention));
            }
            "working" if self.working > 1 => text.push_str(&format!(" · {} tasks", self.working)),
            _ => {}
        }
        Some(inline_status_pill(&row.record, text, c))
    }
}

pub(super) fn status_color(state: &str, c: Chrome) -> u32 {
    match state {
        "error" => 0xd65454,
        "blocked" => 0xbc7a24,
        "working" => c.accent,
        "done" => 0x488751,
        _ => c.muted,
    }
}

pub(super) fn status_label(record: &ProgramStatus, wait: Option<u64>) -> String {
    let mut text = match record.state.as_str() {
        "idle" => "Idle",
        "working" => "Working",
        "done" => "Done",
        "blocked" => "Blocked",
        "error" => "Error",
        state => state,
    }
    .to_owned();
    if let Some(progress) = record.progress {
        text.push_str(&format!(" · {progress}%"));
    }
    if let Some(seconds) = wait {
        text.push_str(" · ");
        text.push_str(&wait_label(seconds));
    }
    text
}

fn inline_status_pill(record: &ProgramStatus, text: String, c: Chrome) -> gpui::AnyElement {
    div()
        .id("activity-status")
        .size(px(20.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(activity_dot(
            status_color(&record.state, c),
            record.progress,
        ))
        .tooltip(move |window, cx| hint(text.clone(), window, cx))
        .into_any_element()
}

fn host_status_pill(rows: &[(Row, Option<u64>)], c: Chrome) -> Option<gpui::AnyElement> {
    let (row, wait) = rows
        .iter()
        .min_by_key(|(row, wait)| (priority(&row.record.state), Reverse(*wait)))?;
    let label = status_label(&row.record, *wait);
    Some(inline_status_pill(&row.record, label, c))
}

pub(super) const ACTIVITY_DOT_SIZE: f32 = 10.;

pub(super) fn activity_dot(color: u32, progress: Option<i64>) -> gpui::AnyElement {
    let dot = div()
        .size(px(ACTIVITY_DOT_SIZE))
        .flex_shrink_0()
        .rounded_full();
    let Some(progress) = progress else {
        return dot
            .bg(gpui::linear_gradient(
                155.,
                gpui::linear_color_stop(rgb(blend(color, 0xffffff, 0.18)), 0.),
                gpui::linear_color_stop(rgb(blend(color, 0x000000, 0.24)), 1.),
            ))
            .relative()
            .child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left(px(2.))
                    .w(px(5.))
                    .h(px(3.))
                    .rounded_full()
                    .bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(gpui::rgba(0xffffff55), 0.),
                        gpui::linear_color_stop(gpui::rgba(0xffffff00), 1.),
                    )),
            )
            .into_any_element();
    };
    let progress = progress.clamp(0, 100);
    dot.border_1()
        .border_color(rgb(color))
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| {
                    if progress == 0 {
                        return;
                    }
                    let radius = bounds.size.width * 0.5;
                    let center = bounds.center();
                    let mut pie = gpui::PathBuilder::fill();
                    pie.move_to(center);
                    let angle = std::f32::consts::TAU * progress as f32 / 100.;
                    let steps = (angle * 5.).ceil() as usize;
                    for i in 0..=steps {
                        let a = angle * i as f32 / steps as f32;
                        pie.line_to(center + gpui::point(radius * a.sin(), radius * -a.cos()));
                    }
                    pie.close();
                    if let Ok(path) = pie.build() {
                        window.paint_path(path, rgb(color));
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn tab_activity_badge(
    color: u32,
    record: &ProgramStatus,
    prefs: &Preferences,
) -> (gpui::AnyElement, Option<gpui::AnyElement>) {
    use gpui::{Animation, AnimationExt};

    let dot = div()
        .flex_shrink_0()
        .relative()
        .child(activity_dot(color, record.progress));
    let attention = matches!(record.state.as_str(), "blocked" | "error");
    let motion =
        attention && prefs.flag(opt::ANIMATE_BLOCKED) && super::appearance::duration(prefs) > 0.;
    let dot = if motion {
        dot.with_animation(
            gpui::SharedString::from(record.state.clone()),
            Animation::new(Duration::from_millis(520)),
            |dot, value| dot.top(px(-3. * (value * std::f32::consts::PI).sin().max(0.))),
        )
        .into_any_element()
    } else {
        dot.into_any_element()
    };
    let message = record.msg.trim();
    let message = (attention && !message.is_empty()).then(|| {
        let text = if message.contains(['\n', '\r']) {
            gpui::SharedString::from(message.replace(['\n', '\r'], " "))
        } else {
            gpui::SharedString::new(message)
        };
        if !motion {
            return div()
                .min_w_0()
                .flex_grow()
                .truncate()
                .text_size(px(12.))
                .child(text)
                .into_any_element();
        }
        gpui::canvas(
            |_, _, _| (),
            move |bounds, (), window, cx| {
                if window.content_mask().bounds.intersect(&bounds).is_empty() {
                    return;
                }
                let run = window.text_style().to_run(text.len());
                let line = window
                    .text_system()
                    .shape_line(text.clone(), px(12.), &[run], None);
                let overflow = f32::from(line.width - bounds.size.width);
                let mut origin = bounds.origin;
                if overflow > 0. && window.is_window_active() {
                    let elapsed = window.with_global_id(text.clone().into(), |id, window| {
                        window.with_element_state(id, |since: Option<std::time::Instant>, _| {
                            let start = since.unwrap_or_else(std::time::Instant::now);
                            (start.elapsed().as_secs_f32(), start)
                        })
                    });
                    let travel = (overflow / 40.).min(8.);
                    if elapsed < travel + 2. {
                        let progress = ((elapsed - 1.) / travel).clamp(0., 1.);
                        origin.x -= px(overflow * progress);
                        super::appearance::request_frame(window, "tab-message");
                    }
                }
                window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                    let _ = line.paint(origin, bounds.size.height, window, cx);
                });
            },
        )
        .flex_1()
        .min_w_0()
        .h(px(18.))
        .into_any_element()
    });
    (dot, message)
}

fn play_sound(state: &str, volume: i64) {
    type Sound = (&'static str, f64);
    static SOUNDS: std::sync::OnceLock<Option<tokio::sync::mpsc::Sender<Sound>>> =
        std::sync::OnceLock::new();
    let event = match state {
        "error" => "dialog-error",
        "blocked" => "dialog-warning",
        _ => "complete",
    };
    let db = 20.0 * (volume as f64 / 100.0).log10();
    if let Some(queue) = SOUNDS.get_or_init(|| {
        let runtime = crate::platform::runtime::shared().ok()?;
        let (send, mut receive) = tokio::sync::mpsc::channel::<Sound>(8);
        runtime.spawn(async move {
            while let Some((event, db)) = receive.recv().await {
                let mut command = tokio::process::Command::new("canberra-gtk-play");
                command
                    .args(["--id", event, "--volume", &db.to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                if let Ok(mut child) = command.spawn()
                    && tokio::time::timeout(Duration::from_secs(3), child.wait())
                        .await
                        .is_err()
                {
                    let _ = child.kill().await;
                }
            }
        });
        Some(send)
    }) {
        let _ = queue.try_send((event, db));
    }
}

#[cfg(not(target_os = "linux"))]
fn publish_badge(_: usize) {}

#[cfg(target_os = "linux")]
fn publish_badge(count: usize) {
    use std::sync::OnceLock;
    use tokio::sync::mpsc;
    let Ok(runtime) = crate::platform::runtime::shared() else {
        return;
    };
    static SENDER: OnceLock<mpsc::UnboundedSender<usize>> = OnceLock::new();
    let sender = SENDER.get_or_init(|| {
        let (tx, mut rx) = mpsc::unbounded_channel::<usize>();
        runtime.spawn(async move {
            let mut connection = None;
            while let Some(count) = rx.recv().await {
                if connection.is_none() {
                    connection = zbus::Connection::session().await.ok();
                }
                let Some(bus) = &connection else { continue };
                let properties = HashMap::from([
                    ("count", zbus::Variant::I64(count as i64)),
                    ("count-visible", zbus::Variant::Bool(count != 0)),
                ]);
                if bus
                    .emit_signal(
                        None::<&str>,
                        "/com/canonical/unity/launcherentry/rex",
                        "com.canonical.Unity.LauncherEntry",
                        "Update",
                        &("application://rexorz.desktop", properties),
                    )
                    .await
                    .is_err()
                {
                    connection = None;
                }
            }
        });
        tx
    });
    let _ = sender.send(count);
}
