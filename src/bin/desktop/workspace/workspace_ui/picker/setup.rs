use super::*;
use crate::{
    config::shortcuts::{self, Edit},
    settings::options::general::{DEVELOPER, QUICK_SWITCHER},
};
use rex_api::workspace::LayoutAction;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

fn choice(title: String, action: &str, args: Value) -> Choice {
    Choice {
        title,
        action: action.into(),
        args,
    }
}

fn navigation_choice(
    kind: &str,
    title: &str,
    detail: &str,
    status: Option<&str>,
    action: &str,
    mut args: Value,
) -> Choice {
    args["display"] = json!({"title":title,"detail":detail,"status":status});
    let title = match status {
        Some(status) => format!("{kind} · {title} · {status} · {detail}"),
        None => format!("{kind} · {title} · {detail}"),
    };
    choice(title, action, args)
}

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
        self.open_sheet(Sheet::Navigate, String::new(), window, cx);
    }
    pub(super) fn navigation_rows(&self, picker: &Picker, cx: &gpui::App) -> Vec<Choice> {
        let unified = Self::new_quick_switcher(cx);
        let now = time::OffsetDateTime::now_utc();
        let mut rows = Vec::new();
        self.connection
            .append_navigation_rows(&mut rows, picker, unified, now, None);
        if picker.kind == Sheet::Navigate && !self.connection.identity.read_only {
            for host in &self.hosts {
                if !host.identity.read_only && host.session.commands.is_some() {
                    host.append_navigation_rows(
                        &mut rows,
                        picker,
                        unified,
                        now,
                        Some(("host_id", host.identity.id.0)),
                    );
                }
            }
            for (handle, host) in self.connected_host_windows(picker.origin, cx) {
                if !host.connection.identity.read_only {
                    host.connection.append_navigation_rows(
                        &mut rows,
                        picker,
                        unified,
                        now,
                        Some(("host_window", handle.window_id().as_u64())),
                    );
                }
            }
        }
        rows
    }

    pub(super) fn shortcut_rows(&self, picker: &Picker) -> Vec<Choice> {
        let Some(state) = self.connection.session.state.as_ref() else {
            return vec![];
        };
        let bindings = state.keymap["bindings"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if picker.kind == Sheet::ShortcutChoices {
            let mut rows = vec![choice("Record New Shortcut…".into(), "record", Value::Null)];
            for b in bindings.iter().filter(|b| {
                b["action"].as_str() == picker.target_id.as_deref()
                    && b["args"] == picker.shortcut_args
                    && b["mode"].is_null()
            }) {
                if let Some(keys) = b["keys"].as_array() {
                    let names = keys
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !names.is_empty() {
                        rows.push(choice(
                            format!("Remove {names}"),
                            "remove",
                            b["keys"].clone(),
                        ));
                    }
                }
            }
            rows.push(choice(
                "Reset Recorded Shortcuts".into(),
                "reset",
                Value::Null,
            ));
            return rows;
        }
        let declarations = crate::workspace::workspace_keys::default_keymap_request();
        let mut rows = Vec::new();
        let mut seen = HashSet::new();
        for a in declarations["actions"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(self.extra_actions())
        {
            let Some(id) = a["name"].as_str() else {
                continue;
            };
            let title = a["title"].as_str().filter(|s| !s.is_empty()).unwrap_or(id);
            if a["args"]["required"].as_array().is_none_or(Vec::is_empty)
                && seen.insert((id.to_owned(), String::new()))
            {
                rows.push(choice(title.into(), id, Value::Null));
            }
            for b in bindings
                .iter()
                .filter(|b| b["action"] == id && !b["args"].is_null() && b["mode"].is_null())
            {
                let args = b["args"].to_string();
                if seen.insert((id.to_owned(), args.clone())) {
                    rows.push(choice(format!("{title} {args}"), id, b["args"].clone()));
                }
            }
        }
        rows
    }
    pub(super) fn choose_setup_row(
        &mut self,
        row: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &self.picker else {
            return;
        };
        match p.kind {
            Sheet::Navigate | Sheet::NavigateSession => {
                let Some(session) = row.args["session"].as_str() else {
                    return;
                };
                if row.action == "expand" {
                    self.open_sheet(Sheet::NavigateSession, String::new(), window, cx);
                    if let Some(p) = &mut self.picker {
                        p.target_id = Some(session.into());
                    }
                    return;
                }
                let action = LayoutAction::Navigate {
                    session: session.into(),
                    window: row.args["window"].as_str().map(str::to_owned),
                    block: row.args["block"].as_str().map(str::to_owned),
                };
                self.close_sheet(window, cx);
                if let Some(host) = row.args["host_id"].as_u64() {
                    let id = HostId(host);
                    if self.hosts.iter().any(|host| {
                        host.identity.id == id
                            && !host.identity.read_only
                            && host.session.commands.is_some()
                    }) {
                        self.select_attached_host(id, window, cx);
                        self.send(WorkspaceAction::Layout(action), cx);
                    }
                } else if let Some(host_window) = row.args["host_window"].as_u64() {
                    self.navigate_other_host(host_window.into(), action, window, cx);
                } else {
                    self.send(WorkspaceAction::Layout(action), cx);
                }
            }
            Sheet::ShortcutActions => {
                self.open_sheet(Sheet::ShortcutChoices, String::new(), window, cx);
                if let Some(p) = &mut self.picker {
                    p.target_id = Some(row.action);
                    p.shortcut_args = row.args;
                }
            }
            Sheet::ShortcutChoices => {
                let Some(action) = p.target_id.clone() else {
                    return;
                };
                let args = p.shortcut_args.clone();
                if row.action == "record" {
                    self.open_sheet(Sheet::ShortcutRecord, String::new(), window, cx);
                    if let Some(p) = &mut self.picker {
                        p.target_id = Some(action);
                        p.shortcut_args = args;
                    }
                } else {
                    let edit = if row.action == "reset" {
                        Edit::Reset
                    } else {
                        let Ok(keys) = serde_json::from_value(row.args) else {
                            return;
                        };
                        Edit::Remove(keys)
                    };
                    self.commit_shortcut(&action, &args, edit, window, cx);
                }
            }
            _ => {}
        }
    }

    fn navigate_other_host(
        &self,
        destination: gpui::WindowId,
        action: LayoutAction,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.connection.identity.read_only {
            return;
        }
        let origin = window.window_handle().downcast::<Self>();
        let origin_id = window.window_handle().window_id();
        let target = cx
            .windows()
            .into_iter()
            .find(|handle| handle.window_id() == destination)
            .and_then(|handle| handle.downcast::<Self>())
            .map(|handle| {
                // Prefer a window already showing this session on the same connection.
                let LayoutAction::Navigate { session, .. } = &action else {
                    return handle;
                };
                let Ok(host) = handle.read(cx) else {
                    return handle;
                };
                cx.windows()
                    .into_iter()
                    .filter(|window| window.window_id() != origin_id)
                    .filter_map(|window| window.downcast::<Self>())
                    .find(|window| {
                        window.read(cx).is_ok_and(|ui| {
                            ui.matches_host(&host.connection.identity.socket, false)
                                && ui
                                    .connection
                                    .session
                                    .state
                                    .as_ref()
                                    .and_then(|s| s.view.as_ref())
                                    .is_some_and(|view| view.session_id == *session)
                        })
                    })
                    .unwrap_or(handle)
            });
        cx.defer(move |cx| {
            let jumped = target
                .and_then(|handle| {
                    handle
                        .update(cx, |ui, window, cx| {
                            if ui.connection.session.commands.is_none()
                                || ui.connection.identity.read_only
                                || ui.pinned_tab.is_some()
                            {
                                return false;
                            }
                            window.activate_window();
                            cx.activate(true);
                            ui.focus_terminal(window, cx);
                            ui.send(WorkspaceAction::Layout(action), cx);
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
    fn commit_shortcut(
        &mut self,
        action: &str,
        args: &Value,
        edit: Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(&edit, Edit::Bind(keys) if keys.is_empty()) {
            if let Some(p) = &mut self.picker {
                p.key_error = Some("Record at least one key.".into());
            }
            cx.notify();
            return;
        }
        let save = shortcuts::save_background(action.to_owned(), args.clone(), edit, cx);
        self.close_sheet(window, cx);
        cx.spawn(async move |view, cx| {
            if let Err(error) = save.await {
                let _ = view.update(cx, |view, cx| {
                    view.connection_notice(Some(format!("{error:#}")), cx)
                });
            }
        })
        .detach();
    }
    pub(super) fn record_shortcut_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &mut self.picker else {
            return;
        };
        use shortcuts::RecordOutcome::*;
        match shortcuts::record_keystroke(
            event,
            &mut p.recorded,
            window.modifiers().shift,
            cx.keyboard_layout().name() == "English (US)",
        ) {
            Cancel => self.close_sheet(window, cx),
            Save => {
                if let Some(action) = p.target_id.clone() {
                    let args = p.shortcut_args.clone();
                    let keys = p.recorded.clone();
                    self.commit_shortcut(&action, &args, Edit::Bind(keys), window, cx);
                }
            }
            outcome @ (Changed | Invalid) => {
                p.key_error = matches!(outcome, Invalid)
                    .then(|| "Hold Ctrl, Alt, or Super with a typing key.".into());
                cx.notify();
            }
            Ignored => {}
        }
    }
}

impl HostConnection {
    fn append_navigation_rows(
        &self,
        rows: &mut Vec<Choice>,
        picker: &Picker,
        unified: bool,
        now: time::OffsetDateTime,
        destination: Option<(&'static str, u64)>,
    ) {
        let Some(state) = &self.session.state else {
            return;
        };
        let browsing_sessions = !unified
            && picker.kind == Sheet::Navigate
            && matches!(
                picker.navigation_filter,
                palette::NavigationFilter::All | palette::NavigationFilter::Sessions
            )
            && picker.query.trim().is_empty();
        let open = if browsing_sessions && destination.is_none() {
            "expand"
        } else {
            "goto"
        };
        for session in &state.sessions {
            if picker.kind == Sheet::NavigateSession
                && picker.target_id.as_ref() != Some(&session.session_id)
            {
                continue;
            }
            let Some(view) = state.session_view(&session.session_id) else {
                continue;
            };
            let title = label(&session.label, &session.session_id);
            let mut target = json!({"session": session.session_id});
            if let Some((key, id)) = destination {
                target[key] = json!(id);
            }
            rows.push(navigation_choice(
                "Session",
                &title,
                &self.identity.name,
                None,
                open,
                target.clone(),
            ));
            if browsing_sessions {
                continue;
            }
            for tab in &view.windows {
                let tab_title = label(&tab.label, &tab.window_id);
                let mut target = target.clone();
                target["window"] = json!(tab.window_id);
                rows.push(navigation_choice(
                    "Tab",
                    &tab_title,
                    &format!("{title} · {}", self.identity.name),
                    None,
                    "goto",
                    target.clone(),
                ));
                for block in tab.layers.iter().flat_map(|l| &l.blocks) {
                    let mut target = target.clone();
                    target["block"] = json!(block.block_id);
                    let terminal_title = state.pane_title(block);
                    let name = label(&block.label, &terminal_title);
                    let name = label(&name, &block.block_id);
                    let records = state.pane_activity(&block.block_id);
                    let wait = self.activity.pane_wait(&block.block_id, records, now);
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
                            format!("{} · {context}", super::super::activity::wait_label(wait))
                        }
                        None => context,
                    };
                    rows.push(navigation_choice(
                        "Pane",
                        &name,
                        &detail,
                        None,
                        "goto",
                        target.clone(),
                    ));
                    if unified || picker.navigation_filter == palette::NavigationFilter::Activity {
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
                            let mut row = navigation_choice(
                                "Process",
                                process_name,
                                &detail,
                                Some(&process.state),
                                "goto",
                                target.clone(),
                            );
                            let badge = match process.state.as_str() {
                                "blocked" => Some(wait.map_or_else(
                                    || "Blocked".into(),
                                    super::super::activity::wait_label,
                                )),
                                "error" => Some("Error".into()),
                                "working" => {
                                    process.progress.map(|progress| format!("{progress}%"))
                                }
                                "done" => OffsetDateTime::parse(&process.updated_at, &Rfc3339)
                                    .ok()
                                    .map(|updated| since(now, updated)),
                                _ => None,
                            };
                            row.args["display"]["badge"] = json!(badge);
                            rows.push(row);
                        }
                    }
                }
            }
        }
    }
}
