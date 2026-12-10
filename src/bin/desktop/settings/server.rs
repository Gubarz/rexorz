mod device_policy;

use super::*;
use anyhow::{Context as _, ensure};
use device_policy::DevicePolicy;
use rex_client::{
    connection::call_api,
    remote::operations::{ResumeRules, resume_rules, server_build, tailscale_address},
    workspace::{ServerBuild, WorkspaceState},
};
use serde_json::{Value, json};
use std::path::PathBuf;

#[derive(PartialEq, Eq)]
pub(crate) struct ServerTarget {
    pub(crate) source: gpui::EntityId,
    pub(crate) workspace: gpui::WeakEntity<crate::workspace_ui::WorkspaceUi>,
    pub(crate) name: String,
    pub(crate) socket: PathBuf,
    pub(crate) writable: bool,
    pub(crate) personal: bool,
}

pub(crate) fn refresh_server_access(source: gpui::EntityId, writable: bool, cx: &mut App) {
    if let Some(handle) = cx
        .windows()
        .into_iter()
        .find_map(|w| w.downcast::<Settings>())
    {
        let _ = handle.update(cx, |view, _, cx| {
            if view.server.target.source == source && view.server.target.writable != writable {
                view.server.target.writable = writable;
                view.server.resume_rules = None;
                if writable && view.page == Page::Section("server") {
                    view.refresh_server(cx);
                }
                cx.notify();
            }
        });
    }
}

#[derive(Default)]
struct Setup {
    hostname: String,
    tags: Vec<String>,
    control_url: String,
    allow_members: Option<bool>,
    outbound: bool,
}

pub(super) struct ServerSection {
    pub(super) target: ServerTarget,
    pub(super) status: Option<Value>,
    pub(super) build: Option<ServerBuild>,
    setup: Setup,
    task: Option<gpui::Task<()>>,
    pub(super) releases: server_releases::ServerReleases,
    editor: Option<(&'static str, gpui::Entity<OptionField>)>,
    resume_rules: Option<Result<ResumeRules, String>>,
    device_policy: Option<Result<DevicePolicy, String>>,
    _resume_subscription: Option<gpui::Subscription>,
}

pub(super) struct RestoreRow {
    pub(super) label: String,
    pub(super) value: String,
    pub(super) detail: Option<String>,
}

impl RestoreRow {
    fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            detail: None,
        }
    }
}

impl ServerSection {
    pub(super) fn new(target: ServerTarget, cx: &mut Context<Settings>) -> Self {
        let resume_subscription = target.workspace.upgrade().map(|workspace| {
            cx.subscribe(
                &workspace,
                |settings, _, _: &crate::workspace_ui::ProgramResumeUpdated, cx| {
                    if settings.page == Page::Section("server") {
                        cx.notify();
                    }
                },
            )
        });
        Self {
            target,
            status: None,
            build: None,
            setup: Setup::default(),
            task: None,
            releases: server_releases::ServerReleases::default(),
            editor: None,
            resume_rules: None,
            device_policy: None,
            _resume_subscription: resume_subscription,
        }
    }

    fn enable_args(&self, allow: bool, outbound: Option<bool>, starting: bool) -> Value {
        let mut args = json!({"allow_tailnet_members": allow});
        if let Some(outbound) = outbound {
            args["outbound"] = json!(outbound);
        }
        if !starting {
            return args;
        }
        if !self.setup.hostname.is_empty() {
            args["hostname"] = json!(self.setup.hostname);
        }
        if !self.setup.tags.is_empty() {
            args["advertise_tags"] = json!(self.setup.tags);
        }
        if !self.setup.control_url.is_empty() {
            args["control_url"] = json!(self.setup.control_url);
        }
        args
    }
}

impl Settings {
    fn resume_workspace<'a>(&self, cx: &'a App) -> Option<&'a WorkspaceState> {
        self.server
            .target
            .workspace
            .upgrade()?
            .read(cx)
            .server_resume_state(&self.server.target.socket)
    }

    fn resume_revision(&self, workspace: Option<&WorkspaceState>) -> Option<u64> {
        workspace
            .map(|state| state.server.api_revision)
            .or_else(|| {
                match self
                    .server
                    .status
                    .as_ref()?
                    .as_object()?
                    .get("api_revision")
                {
                    Some(value) => value.as_u64(),
                    None => Some(0),
                }
            })
    }

    pub(super) fn show_resume_rules(&self, cx: &App) -> bool {
        cfg!(target_os = "linux")
            && self.server.target.writable
            && self
                .resume_revision(self.resume_workspace(cx))
                .is_some_and(|rev| rev >= 24)
    }

    pub(super) fn restore_sections(&self, cx: &App) -> Vec<(&'static str, Vec<RestoreRow>)> {
        let workspace = self.resume_workspace(cx);
        let revision = self.resume_revision(workspace);
        let pane_status = "Pane Resume Status";
        let mut rows = Vec::new();
        match (revision, workspace) {
            (Some(rev), _) if rev < 24 => rows.push(RestoreRow::new(
                pane_status,
                "Requires Rex Server Preview 25 (API revision 24)",
            )),
            (Some(_), Some(state)) => {
                let (ready, blocked) = state.resume_counts();
                let summary = if ready + blocked == 0 {
                    "No live resume records".into()
                } else {
                    format!("{ready} ready to resume, {blocked} not eligible")
                };
                rows.push(RestoreRow::new(pane_status, summary));
                let generated = cx
                    .global::<Preferences>()
                    .flag(crate::options::terminal::PREFER_GENERATED);
                for view in state
                    .sessions
                    .iter()
                    .filter_map(|session| state.session_view(&session.session_id))
                {
                    for tab in &view.windows {
                        for pane in tab.layers.iter().flat_map(|layer| &layer.blocks) {
                            let Some(resume) = state.pane_resume(&pane.block_id) else {
                                continue;
                            };
                            let title = state.display_title(pane, generated);
                            let tab_title = state.tab_title(tab, generated);
                            let mut location = vec![if view.label.is_empty() {
                                "Session"
                            } else {
                                &view.label
                            }];
                            if !tab_title.is_empty() && tab_title != title {
                                location.push(&tab_title);
                            }
                            location.push(if title.is_empty() { "Terminal" } else { &title });
                            rows.push(RestoreRow::new(
                                location.join(" · "),
                                resume.display_status(),
                            ));
                        }
                    }
                }
            }
            _ => rows.push(RestoreRow::new(pane_status, "Waiting for the workspace")),
        }
        let mut sections = vec![("Session Restore", rows)];
        if self.server.target.writable && revision.is_some_and(|rev| rev >= 24) {
            let rules = match &self.server.resume_rules {
                Some(Ok(summary)) => {
                    let mut rows: Vec<_> = summary
                        .rules
                        .iter()
                        .map(|rule| {
                            let source = match (rule.built_in, rule.locally_configured()) {
                                (true, true) => "Built in · Local override",
                                (true, false) => "Built in",
                                (false, _) => "Local configuration",
                            };
                            let dir = if rule.directories().is_empty() {
                                "Any directory".to_owned()
                            } else {
                                rule.directories().join(", ")
                            };
                            let (keep, drop) = rule.flags();
                            let refused = rule.refused_flag_overrides();
                            let mut value = format!("{source} · {dir}");
                            if rule.detects_foreground() {
                                value.push_str(" · Detects foreground program");
                            }
                            if rule.has_run_override() {
                                value.push_str(" · Uses fixed restart command");
                            }
                            value.push_str(&format!(
                                " · {} flags kept, {} dropped",
                                keep.len(),
                                drop.len()
                            ));
                            if !refused.is_empty() {
                                value.push_str(&format!(", {} refused", refused.len()));
                            }
                            if !rule.kept_env.is_empty() {
                                value.push_str(&format!(
                                    " · {} environment variables kept",
                                    rule.kept_env.len()
                                ));
                            }
                            let detail = [
                                ("Kept flags", keep),
                                ("Dropped flags", drop),
                                ("Refused flags", refused),
                                (
                                    "Kept environment",
                                    rule.kept_env.iter().map(String::as_str).collect(),
                                ),
                            ]
                            .into_iter()
                            .filter(|(_, flags)| !flags.is_empty())
                            .map(|(label, flags)| format!("{label} · {}", flags.join(", ")))
                            .collect::<Vec<_>>()
                            .join("\n");
                            RestoreRow {
                                label: rule.name.clone(),
                                value,
                                detail: (!detail.is_empty()).then_some(detail),
                            }
                        })
                        .collect();
                    if !summary.omitted.is_empty() {
                        rows.push(RestoreRow::new(
                            "Rules not in force",
                            summary
                                .omitted
                                .iter()
                                .map(|rule| rule.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", "),
                        ));
                    }
                    if rows.is_empty() {
                        rows.push(RestoreRow::new("Rules", "No resume trust rules"));
                    }
                    rows
                }
                Some(Err(error)) => vec![RestoreRow::new("Rules", error.clone())],
                None if self.server.task.is_some() => {
                    vec![RestoreRow::new("Rules", "Checking local configuration…")]
                }
                None => vec![RestoreRow::new("Rules", "Unavailable")],
            };
            sections.push(("Resume Trust Rules", rules));
        }
        sections
    }

    pub(super) fn set_server_target(&mut self, target: ServerTarget, cx: &mut Context<Self>) {
        if self.server.target == target {
            return;
        }
        self.server = ServerSection::new(target, cx);
        if self.page == Page::Section("server") {
            self.refresh_server(cx);
        }
        if self.page == Page::ServerVersions {
            self.inspect_server_installation(cx);
        }
    }

    pub(super) fn refresh_server(&mut self, cx: &mut Context<Self>) {
        self.server_request(None, cx);
    }

    fn server_request(&mut self, action: Option<(&'static str, Value)>, cx: &mut Context<Self>) {
        if self.server.task.is_some() || action.is_some() && !self.server.target.writable {
            return;
        }
        self.error = None;
        let socket = self.server.target.socket.clone();
        let refresh = action.is_none();
        let inspect_config = cfg!(target_os = "linux") && self.server.target.writable && refresh;
        let local_policy = self.server.target.writable || self.server.target.personal;
        let inspect_policy = refresh && local_policy;
        let policy = inspect_policy.then(|| cx.background_spawn(async { DevicePolicy::read() }));
        let work = cx.background_spawn(async move {
            let build = refresh.then(|| server_build(&socket).ok());
            let (result, mut status) = crate::workspace_ui::run_file_task(async {
                let result = match action {
                    Some((operation, args)) => Some(
                        call_api(
                            &socket,
                            &format!("server.tailscale.{operation}"),
                            None,
                            args,
                        )
                        .await,
                    ),
                    None => None,
                };
                Ok((
                    result,
                    call_api(&socket, "server.status", None, json!({})).await?,
                ))
            })?;
            let rules =
                if inspect_config && status["api_revision"].as_u64().is_some_and(|rev| rev >= 24) {
                    Some(
                        status["pid"]
                            .as_u64()
                            .context("Rex did not report a PID for the local server")
                            .and_then(|pid| resume_rules(&socket, pid))
                            .map_err(|error| error.to_string()),
                    )
                } else {
                    None
                };
            if let Some(result) = result
                && let Some(auth_url) = result?["tailscale"]["auth_url"].as_str()
                && status["tailscale"]["state"] == "needs_login"
            {
                status["tailscale"]["auth_url"] = json!(auth_url);
            }
            Ok::<_, anyhow::Error>((status, build, rules))
        });
        self.server.task = Some(cx.spawn(async move |view, cx| {
            let policy = match policy {
                Some(task) => task
                    .await
                    .transpose()
                    .map(|result| result.map_err(|e| format!("{e:#}"))),
                None => None,
            };
            let outcome = work.await;
            let _ = view.update(cx, |view, cx| {
                view.server.task = None;
                if inspect_policy {
                    view.server.device_policy = policy;
                }
                match outcome {
                    Ok((status, build, rules)) => {
                        let should_inspect_config = cfg!(target_os = "linux")
                            && !inspect_config
                            && view.server.resume_rules.is_none()
                            && view.server.target.writable
                            && status["api_revision"].as_u64().is_some_and(|rev| rev >= 24);
                        let should_inspect_policy =
                            refresh && !local_policy && view.server.target.writable;
                        view.server.status = Some(status);
                        if let Some(build) = build {
                            view.server.build = build;
                        }
                        if view.server.target.writable
                            && let Some(rules) = rules
                        {
                            view.server.resume_rules = Some(rules);
                        }
                        if view.page == Page::Section("server")
                            && (should_inspect_config || should_inspect_policy)
                        {
                            view.refresh_server(cx);
                        }
                    }
                    Err(error) => {
                        if refresh {
                            view.server.status = None;
                            view.server.build = None;
                        }
                        if view.page == Page::Section("server") {
                            view.error = Some(format!("{error:#}"));
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn edit_server_field(&mut self, name: &'static str, value: String, cx: &mut Context<Self>) {
        if self.server.task.is_some() || !self.server.target.writable {
            return;
        }
        let this = cx.weak_entity();
        let editor = cx.new(|cx| {
            OptionField::with_value(value, cx, move |value, cx| {
                this.update(cx, |settings, cx| {
                    settings.save_server_field(name, value.trim(), cx)
                })?
            })
        });
        self.server.editor = Some((name, editor));
        cx.notify();
    }

    fn save_server_field(&mut self, name: &str, value: &str, cx: &mut Context<Self>) -> Result<()> {
        ensure!(
            self.server.task.is_none() && self.server.target.writable,
            "Rex server is unavailable"
        );
        let running = self
            .server
            .status
            .as_ref()
            .is_some_and(|s| s["tailscale"]["state"] != "disabled");
        match name {
            "Preferred Hostname" => {
                ensure!(
                    (value.is_empty() && !running)
                        || (!value.is_empty()
                            && value.len() <= 63
                            && value
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                            && !value.starts_with('-')
                            && !value.ends_with('-')),
                    "Use up to 63 letters, digits and hyphens, with no hyphen at either end"
                );
                if running {
                    self.server_request(Some(("rename", json!({"hostname": value}))), cx);
                }
                self.server.setup.hostname = value.into();
            }
            "Tags" => {
                let tags: Vec<String> = value
                    .split([',', ' '])
                    .filter(|part| !part.is_empty())
                    .map(str::to_owned)
                    .collect();
                ensure!(
                    tags.iter().all(|tag| {
                        tag.strip_prefix("tag:").is_some_and(|name| {
                            !name.is_empty()
                                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                        })
                    }),
                    "Enter Tailscale tags such as tag:rex, separated by commas"
                );
                self.server.setup.tags = tags;
            }
            "Control Server" => {
                if !value.is_empty() {
                    let url = url::Url::parse(value).context("Enter a Headscale HTTP(S) URL")?;
                    ensure!(
                        matches!(url.scheme(), "http" | "https")
                            && url.host().is_some()
                            && url.username().is_empty()
                            && url.password().is_none()
                            && url.fragment().is_none(),
                        "Enter a Headscale HTTP(S) URL"
                    );
                }
                self.server.setup.control_url = value.into();
            }
            _ => unreachable!(),
        }
        self.server.editor = None;
        cx.notify();
        Ok(())
    }

    pub(super) fn server_panel(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let pending = self.server.task.is_some();
        let status = self.server.status.as_ref().unwrap_or(&Value::Null);
        let tail = &status["tailscale"];
        let state = tail["state"].as_str().unwrap_or("");
        let enabled = !matches!(state, "" | "disabled");
        let writable = self.server.target.writable && !pending;
        let connected = status["pid"].as_u64().is_some();
        let status_label = match (pending, connected) {
            (true, _) => "Checking…",
            (false, true) => "Connected",
            (false, false) => "Unavailable",
        };
        let mut overview = Self::list_group(c)
            .child(Self::value_row(
                "Host",
                Self::muted(&self.server.target.name, c),
            ))
            .child(Self::value_row(
                "Server Status",
                Self::muted(status_label, c),
            ));
        if let Some(start) = status["started_at"].as_str() {
            let started =
                time::OffsetDateTime::parse(start, &time::format_description::well_known::Rfc3339)
                    .ok();
            if let Some(started) = started {
                let age = (time::OffsetDateTime::now_utc() - started)
                    .whole_seconds()
                    .max(0);
                let text = if age >= 3600 {
                    format!("{}h {}m", age / 3600, age / 60 % 60)
                } else {
                    format!("{}m {}s", age / 60, age % 60)
                };
                overview = overview.child(Self::value_row("Uptime", Self::muted(&text, c)));
            }
        }
        if let Some(rev) = status["api_revision"].as_u64() {
            overview = overview.child(Self::value_row(
                "Compatibility",
                Self::muted(&format!("Server API revision {rev}"), c),
            ));
        }
        if !pending {
            overview = overview.child(Self::list_button(
                "refresh-server",
                "Refresh",
                c,
                cx,
                Self::refresh_server,
            ));
        }
        let installed = self
            .server
            .build
            .as_ref()
            .map_or("Unavailable", |b| &b.rex_version);
        let mut versions = Self::list_group(c).child(Self::value_row(
            "Running Version",
            Self::muted(installed, c),
        ));
        if self.server.target.personal {
            versions = versions.child(Self::list_button(
                "server-versions",
                "Manage Server Versions",
                c,
                cx,
                |view, cx| view.show(Page::ServerVersions, cx),
            ));
        }
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(Self::section("Rex Server").child(overview))
            .child(
                self.position_preference_row(
                    "Server Version",
                    Self::section("Server Version")
                        .child(versions)
                        .id("Server Version"),
                    cx,
                ),
            );
        for (title, rows) in self.restore_sections(cx) {
            let mut group = Self::list_group(c);
            for (index, row) in rows.into_iter().enumerate() {
                let detail = row.detail;
                let control = div()
                    .max_w(gpui::relative(0.65))
                    .text_color(rgb(c.muted))
                    .child(row.value)
                    .id((title, index))
                    .when_some(detail, |value, detail| {
                        value.tooltip(move |window, cx| {
                            crate::workspace_ui::hint(detail.clone(), window, cx)
                        })
                    });
                group = group.child(Self::value_row(row.label, control));
            }
            panel = panel.child(self.position_preference_row(
                title,
                Self::section(title).child(group).id(title),
                cx,
            ));
        }
        let address = tailscale_address(status).ok();
        let endpoint = address.unwrap_or(if enabled {
            "Waiting for HTTPS"
        } else {
            "Unavailable"
        });
        let mut address_rows =
            Self::list_group(c).child(Self::value_row("Remote Address", Self::muted(endpoint, c)));
        if let Some(address) = address {
            let address = address.to_owned();
            address_rows = address_rows.child(Self::list_button(
                "copy-server-address",
                "Copy Address",
                c,
                cx,
                move |_, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(address.clone()))
                },
            ));
        }
        panel = panel.child(Self::section("Remote Access").child(address_rows));
        if (self.server.target.writable || self.server.target.personal)
            && let Some(policy) = &self.server.device_policy
        {
            panel = panel.child(Self::section("Local Device Policy").child(match policy {
                Ok(policy) => policy.rows(c),
                Err(error) => Self::list_group(c).child(div().p(px(14.)).child(error.clone())),
            }));
        }
        if status.get("pairing").is_some() && self.server.target.writable {
            panel = panel.child(
                Self::section("Device Pairing").child(Self::list_group(c).child(
                    Self::list_button(
                        "manage-device-pairing",
                        "Manage Paired Devices…",
                        c,
                        cx,
                        |view, cx| {
                            if let Err(error) =
                                crate::pairing::open(view.server.target.socket.clone(), cx)
                            {
                                view.error = Some(format!("{error:#}"));
                                cx.notify();
                            }
                        },
                    ),
                )),
            );
        }
        if state.is_empty() {
            return panel;
        }
        let tail_status = match state {
            "disabled" => "Off",
            "needs_login" => "Sign-in needed",
            "needs_machine_approval" => "Needs device approval",
            "running" => "Connected",
            _ => "Starting…",
        };
        let allow = if enabled {
            tail["allow_tailnet_members"].as_bool().unwrap_or(false)
        } else {
            self.server
                .setup
                .allow_members
                .unwrap_or_else(|| tail["allow_tailnet_members"].as_bool().unwrap_or(false))
        };
        let outbound = status["api_revision"]
            .as_u64()
            .filter(|&rev| rev >= 32)
            .map(|_| {
                if enabled {
                    tail["outbound"].as_bool().unwrap_or(false)
                } else {
                    self.server.setup.outbound
                }
            });
        let service = Self::value_row("Serve over Tailscale", Self::switch(enabled, c));
        let limit = Self::value_row(
            "Limit access to your Tailscale account",
            Self::switch(!allow, c),
        );
        let mut rows = Self::list_group(c);
        if writable {
            rows = rows
                .child(
                    Self::list_button("serve-tailscale", service, c, cx, move |view, cx| {
                        if enabled {
                            view.server_request(Some(("disable", json!({}))), cx);
                        } else {
                            view.server_request(
                                Some(("enable", view.server.enable_args(allow, outbound, true))),
                                cx,
                            );
                        }
                    })
                    .px(px(0.)),
                )
                .child(
                    Self::list_button("owner-only", limit, c, cx, move |view, cx| {
                        view.server.setup.allow_members = Some(!allow);
                        if enabled {
                            view.server_request(
                                Some(("enable", view.server.enable_args(!allow, outbound, false))),
                                cx,
                            );
                        } else {
                            cx.notify();
                        }
                    })
                    .px(px(0.)),
                );
        } else {
            rows = rows.child(service).child(limit);
        }
        if let Some(outbound) = outbound {
            let route = Self::value_row(
                "Use This Server for Outbound Tailscale Connections",
                Self::switch(outbound, c),
            );
            if writable {
                rows = rows.child(
                    Self::list_button("tailscale-outbound", route, c, cx, move |view, cx| {
                        if enabled {
                            view.server_request(
                                Some((
                                    "enable",
                                    view.server.enable_args(allow, Some(!outbound), false),
                                )),
                                cx,
                            );
                        } else {
                            view.server.setup.outbound = !outbound;
                            cx.notify();
                        }
                    })
                    .px(px(0.)),
                );
            } else {
                rows = rows.child(route);
            }
        }
        let hostname = if self.server.setup.hostname.is_empty() {
            tail["dns_name"]
                .as_str()
                .and_then(|name| name.split('.').next())
                .unwrap_or("")
        } else {
            self.server.setup.hostname.as_str()
        };
        let tags = if enabled {
            tail["tags"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        } else {
            self.server.setup.tags.join(", ")
        };
        let control = if enabled {
            tail["control_url"].as_str().unwrap_or("")
        } else {
            &self.server.setup.control_url
        };
        for (id, name, value, editable) in [
            (
                "tailscale-hostname",
                "Preferred Hostname",
                hostname,
                writable,
            ),
            (
                "tailscale-tags",
                "Tags",
                tags.as_str(),
                writable && !enabled,
            ),
            (
                "tailscale-control",
                "Control Server",
                control,
                writable && !enabled,
            ),
        ] {
            let row = Self::value_row(
                name,
                Self::muted(if value.is_empty() { "Default" } else { value }, c),
            );
            if editable {
                let value = value.to_owned();
                rows = rows.child(
                    Self::list_button(id, row, c, cx, move |view, cx| {
                        view.edit_server_field(name, value.clone(), cx);
                    })
                    .px(px(0.)),
                );
            } else {
                rows = rows.child(row);
            }
            if let Some((field, editor)) = &self.server.editor
                && *field == name
            {
                rows = rows.child(div().p(px(14.)).child(editor.clone()));
            }
        }
        rows = rows.child(Self::value_row(
            "Sign in to Tailscale",
            Self::muted(tail_status, c),
        ));
        if writable && state == "needs_login" {
            if let Some(url) = tail["auth_url"]
                .as_str()
                .and_then(|url| url::Url::parse(url).ok())
                .filter(|url| matches!(url.scheme(), "https" | "http") && url.host().is_some())
            {
                rows = rows.child(Self::list_button(
                    "open-tailscale-login",
                    "Open Sign-in",
                    c,
                    cx,
                    move |_, cx| cx.open_url(url.as_str()),
                ));
            } else {
                rows = rows.child(Self::list_button(
                    "retry-tailscale-login",
                    "Get Sign-in Link",
                    c,
                    cx,
                    |view, cx| view.server_request(Some(("login", json!({}))), cx),
                ));
            }
        }
        if let Some(error) = tail["error"].as_str() {
            rows = rows.child(div().p(px(14.)).child(error.to_owned()));
        }
        panel.child(
            self.position_preference_row(
                "Tailscale",
                Self::section("Tailscale")
                    .child(rows)
                    .id("tailscale-settings"),
                cx,
            ),
        )
    }

    pub(super) fn muted(value: &str, c: Colors) -> Div {
        div()
            .min_w_0()
            .max_w(gpui::relative(0.55))
            .truncate()
            .text_color(rgb(c.muted))
            .child(value.to_owned())
    }
}
