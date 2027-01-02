//! Commands that create, forward to, pair with or restart the selected host.
use super::{
    PerformReceipt, Sheet, WorkspaceCommands, WorkspaceUi,
    actions::workspace_direction,
    picker::{HostDialog, HostList, PortDialog},
    run_file_task,
};
use crate::{
    config::preferences::{Change, Preferences},
    workspace::hosts::{self, RemoteHosts, connect_workspace_endpoint, ssh_agent, try_endpoints},
};
use anyhow::{Context as _, Result, anyhow};
use gpui::{AppContext, Context, Window};
use rex_api::workspace::{LayoutAction, WorkspaceAction};
use rex_client::remote::operations;
use rex_commands::host::{ForwardCommand, HostCommand, HostTarget, OpenMode};
use rex_config::hosts::SavedHost;
use serde_json::{Value, json};

type Pending = Option<(WorkspaceCommands, PerformReceipt)>;

pub(super) fn reply<T>(request: Pending, result: &Result<T>, success: Value) {
    if let Some((commands, request)) = request {
        match result {
            Ok(_) => {
                let _ = commands.reply_perform(request.call_id, Ok(success));
            }
            Err(error) => {
                let _ = commands
                    .reply_perform(request.call_id, Err(("refused", &format!("{error:#}"))));
            }
        }
    }
}

impl WorkspaceUi {
    pub(super) fn can_host_action(&self, command: &HostCommand) -> bool {
        if self.connection.identity.read_only && !command.allowed_in_read_only() {
            return false;
        }
        let connected = self.connection.session.commands.is_some();
        let state = self.connection.session.state.as_ref();
        match command {
            HostCommand::RestartServer => {
                cfg!(target_os = "linux")
                    && connected
                    && self.connection.identity.is_local()
                    && state.is_some_and(|s| s.server.pid.is_some())
            }
            HostCommand::PairDevice => {
                connected && state.is_some_and(|s| s.server.supports_device_pairing())
            }
            HostCommand::Forward(_) => connected && state.is_some_and(|s| s.view.is_some()),
            HostCommand::Split { .. } => {
                connected
                    && self.active_id().is_some()
                    && state.is_some_and(|s| s.server.api_revision >= 45)
            }
            HostCommand::ListeningPorts => self.connection.listening_ports_available(None),
            HostCommand::Disconnect { .. } | HostCommand::ChooseDisconnect => self
                .host_connections()
                .any(|host| !host.identity.is_local()),
            HostCommand::NewSession { .. }
            | HostCommand::ChooseSessionHost
            | HostCommand::Add
            | HostCommand::Discover
            | HostCommand::Edit
            | HostCommand::Move { .. }
            | HostCommand::Remove(_)
            | HostCommand::Open { .. }
            | HostCommand::ClosePortForward => true,
        }
    }

    fn take_host_request(&mut self) -> Pending {
        let request = self.external_call.take()?;
        Some((self.connection.session.commands.clone()?, request))
    }

    pub(super) fn perform_host_action(
        &mut self,
        command: HostCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            HostCommand::Add => self.open_sheet(
                Sheet::Host(HostDialog::address(false)),
                String::new(),
                window,
                cx,
            ),
            HostCommand::Discover => self.open_sheet(
                Sheet::Host(HostDialog::address(true)),
                String::new(),
                window,
                cx,
            ),
            HostCommand::Edit => self.open_sheet(
                Sheet::Host(HostDialog::list(HostList::Edit)),
                String::new(),
                window,
                cx,
            ),
            HostCommand::Move { down } => self.open_sheet(
                Sheet::Host(HostDialog::list(HostList::Move(down))),
                String::new(),
                window,
                cx,
            ),
            HostCommand::Remove(Some(address)) => {
                self.save_preference(Change::ForgetHost(address), cx)
            }
            HostCommand::Remove(None) => self.open_sheet(
                Sheet::Host(HostDialog::list(HostList::Remove)),
                String::new(),
                window,
                cx,
            ),
            HostCommand::Open {
                mode,
                target,
                read_only,
            } => self.open_selected_host(
                mode,
                target,
                read_only.unwrap_or(self.connection.identity.read_only),
                window,
                cx,
            ),
            HostCommand::ChooseDisconnect => self.open_sheet(
                Sheet::Host(HostDialog::list(HostList::Disconnect)),
                String::new(),
                window,
                cx,
            ),
            HostCommand::Disconnect { host_id, host } => {
                let address = host.as_deref();
                let key = address
                    .and_then(|value| rex_client::remote::hosts::desktop_address(value).ok());
                let pending = self.take_host_request();
                let target = self
                    .host_connections()
                    .find(|host| {
                        !host.identity.is_local()
                            && (host_id == Some(host.identity.id.0)
                                || address == Some(host.identity.name.as_str())
                                || key.as_ref() == Some(&host.identity.canonical_key))
                    })
                    .map(|host| host.identity.id)
                    .context("Choose a connected remote host");
                let result = target.and_then(|id| self.disconnect_attached_host(id, window, cx));
                reply(pending, &result, Value::Null);
                if let Err(error) = result {
                    self.connection_notice(Some(error.to_string()), cx);
                }
            }
            HostCommand::ChooseSessionHost => self.open_sheet(
                Sheet::Host(HostDialog::list(HostList::NewSession)),
                String::new(),
                window,
                cx,
            ),
            HostCommand::NewSession { target, layout } => {
                self.new_host_session(target, layout, window, cx)
            }
            HostCommand::Split { host: None, .. } => self.open_sheet(
                Sheet::Host(HostDialog::list(HostList::Split)),
                String::new(),
                window,
                cx,
            ),
            HostCommand::Split {
                host: Some(host),
                direction,
            } => {
                let Some(block) = self.active_id().map(str::to_owned) else {
                    return;
                };
                self.send(
                    WorkspaceAction::Layout(LayoutAction::SplitOnHost {
                        block,
                        host,
                        direction: workspace_direction(direction),
                    }),
                    cx,
                );
            }
            HostCommand::ClosePortForward => {
                self.open_sheet(Sheet::Ports(PortDialog::Close), String::new(), window, cx)
            }
            HostCommand::ListeningPorts => self.show_listening_ports(None, window, cx),
            HostCommand::Forward(forward) => self.forward_port(forward, window, cx),
            HostCommand::PairDevice => {
                let result =
                    crate::workspace::pairing::open(self.connection.identity.socket.clone(), cx);
                reply(self.take_host_request(), &result, Value::Null);
                if let Err(error) = result {
                    self.connection_notice(Some(format!("{error:#}")), cx);
                }
            }
            HostCommand::RestartServer => self.confirm_server_restart(window, cx),
        }
    }

    fn open_selected_host(
        &mut self,
        mode: OpenMode,
        target: Option<HostTarget>,
        read_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_window = mode == OpenMode::NewWindow;
        match target {
            None => {
                let sheet = Sheet::Host(HostDialog::list(HostList::Open(mode)));
                self.open_sheet(sheet, String::new(), window, cx);
            }
            Some(HostTarget::Local) => {
                let pending = self.take_host_request();
                let socket = self
                    .host_connections()
                    .find(|host| host.identity.is_local())
                    .map(|host| host.identity.socket.clone())
                    .map_or_else(|| Ok(rex_api::endpoint::local_socket(None)?), Ok);
                let opened = socket.and_then(|socket| {
                    self.open_host_here(socket, None, read_only, new_window, window, cx)
                });
                reply(pending, &opened, Value::Null);
                if let Err(error) = opened {
                    self.connection_notice(Some(format!("{error:#}")), cx);
                }
            }
            Some(HostTarget::Saved(host)) => {
                hosts::open_saved_host(*host, read_only, new_window, window, cx)
            }
            Some(HostTarget::Address(address)) => {
                if let Some(host) = cx.global::<RemoteHosts>().saved_host(&address).cloned() {
                    hosts::open_saved_host(host, read_only, new_window, window, cx);
                } else {
                    hosts::open_ssh_workspace(&address, read_only, new_window, window, cx);
                }
            }
        }
    }

    fn confirm_server_restart(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.connection.session.state.as_ref() else {
            return;
        };
        let Some(pid) = state.server.pid else {
            return;
        };
        let socket = self.connection.identity.socket.clone();
        let mut detail =
            "Restarting stops terminal programs.\nSaved sessions restore if enabled.".to_owned();
        if state.server.supports_program_resume() {
            let (ready, blocked) = state.resume_counts();
            let count = if ready == 1 {
                "1 pane is ready to resume.".to_owned()
            } else {
                format!("{ready} panes are ready to resume.")
            };
            detail.push_str(&format!(
                "\n\nWith session restore enabled:\n{count}\nOther panes reopen as shells\nin their saved directories."
            ));
            if blocked == 1 {
                detail.push_str("\n1 pane is not eligible to resume.");
            } else if blocked > 1 {
                detail.push_str(&format!("\n{blocked} panes are not eligible to resume."));
            }
        }
        let confirm = window.prompt(
            gpui::PromptLevel::Warning,
            "Restart the local Rex server?",
            Some(&detail),
            &["Cancel", "Restart Server"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            if confirm.await != Ok(1) {
                return;
            }
            let result = cx
                .background_spawn(async move { operations::restart_local(&socket, pid) })
                .await;
            let _ = view.update_in(cx, |ui, _, cx| {
                ui.connection_notice(
                    Some(match result {
                        Ok(()) => "Rex server restarted".into(),
                        Err(error) => format!("{error:#}"),
                    }),
                    cx,
                )
            });
        })
        .detach();
    }

    fn new_host_session(
        &mut self,
        target: Result<HostTarget, String>,
        layout: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let request = self.take_host_request();
        let target = match target {
            Ok(target) => target,
            Err(message) => {
                let error = anyhow::Error::msg(message);
                self.connection_notice(Some(format!("{error:#}")), cx);
                reply(request, &Err::<(), _>(error), Value::Null);
                return;
            }
        };
        let local = matches!(target, HostTarget::Local);
        let local_socket = self
            .host_connections()
            .find(|host| host.identity.is_local())
            .map(|host| host.identity.socket.clone());
        let startup = cx.global::<Preferences>().startup_command();
        let preferences = cx.global::<Preferences>().clone();
        let cwd = self.layout_cwd();
        let source = self.connection.identity.canonical_key.clone();
        let source_local = self.connection.identity.is_local();
        let (label, candidates) = match target {
            HostTarget::Local => ("Local".into(), Vec::new()),
            HostTarget::Saved(host) => session_endpoints(&host),
            HostTarget::Address(address) => match cx.global::<RemoteHosts>().saved_host(&address) {
                Some(host) => session_endpoints(host),
                None => (address.clone(), vec![address]),
            },
        };
        let lease = cx.global::<RemoteHosts>().find_endpoint(&candidates);
        let connection = lease.as_ref().map(|lease| {
            (
                lease.tunnel.socket().to_owned(),
                lease.endpoint().to_owned(),
            )
        });
        let keys = if connection.is_none() && !local {
            cx.global_mut::<RemoteHosts>()
                .reserve_endpoints(&candidates)
        } else {
            Ok(Vec::new())
        };
        let keys = match keys {
            Ok(keys) => keys,
            Err(error) => {
                self.connection_notice(Some(format!("{error:#}")), cx);
                reply(request, &Err::<(), _>(error), Value::Null);
                return;
            }
        };
        let progress = crate::workspace::hosts::connection_progress(None, window, cx);
        let task = cx.background_spawn(async move {
            let layouts = crate::config::layouts::LayoutCatalog::load()?;
            let mut tunnel = None;
            let (socket, endpoint) = if local {
                (
                    local_socket.map_or_else(|| rex_api::endpoint::local_socket(None), Ok)?,
                    crate::config::layouts::LOCAL_HOST.to_owned(),
                )
            } else if let Some(connection) = connection {
                connection
            } else {
                let agent = ssh_agent(&preferences);
                let (connected, _) = try_endpoints(&label, candidates, |address| {
                    connect_workspace_endpoint(address, &agent, progress.clone())
                })?;
                let connected = tunnel.insert(connected);
                (
                    connected.socket().to_owned(),
                    connected.endpoint().to_owned(),
                )
            };
            let inherited = cwd.filter(|_| {
                if local {
                    source_local
                } else {
                    !source_local && same_layout_host(&source, &endpoint)
                }
            });
            let spec = layouts.resolve(
                layout.as_deref(),
                &label,
                &endpoint,
                inherited,
                preferences.text(rex_config::options::terminal::DEFAULT_FOLDER),
            )?;
            let default = if local && startup.is_none() {
                crate::platform::shell_integration::prepare();
                crate::platform::shell_integration::command()
            } else {
                None
            };
            let id = run_file_task(rex_api::workspace::create_host_session(
                &socket,
                startup.as_deref(),
                default.as_deref(),
                spec.as_ref(),
            ))?;
            Ok((socket, id, tunnel.map(|tunnel| (label, tunnel))))
        });
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let result = task.await;
            let outcome = cx
                .update(|cx| {
                    cx.global_mut::<RemoteHosts>().release_endpoints(keys);
                    let _lease = lease;
                    let handle = handle.downcast::<Self>().context("Workspace closed")?;
                    handle.update(cx, |ui, window, cx| {
                        let result = result.and_then(|(socket, id, tunnel)| {
                            let _lease = tunnel.map(|(label, tunnel)| {
                                cx.global_mut::<RemoteHosts>().register(label, tunnel)
                            });
                            ui.open_host_here(socket, Some(id.clone()), false, false, window, cx)?;
                            Ok(id)
                        });
                        if let Err(error) = &result {
                            ui.connection_notice(Some(format!("{error:#}")), cx);
                        }
                        result
                    })?
                })
                .and_then(|result| result);
            let value = outcome
                .as_ref()
                .map(|id| json!({"session_id":id}))
                .unwrap_or_default();
            reply(request, &outcome, value);
        })
        .detach();
    }

    pub(super) fn start_session_forward(
        &mut self,
        mut forward: operations::SessionForward,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|state| state.view.as_ref())
        else {
            return;
        };
        if self.connection.identity.read_only || self.connection.session.commands.is_none() {
            return;
        }
        let session = view.session_id.clone();
        use operations::SessionForward;
        let label = match &forward {
            SessionForward::Remote(spec) => format!("-R {spec}"),
            SessionForward::Local(spec) => format!("-L {spec}"),
            SessionForward::SshAgent(_) => "SSH agent".to_owned(),
        };
        let label = format!("{label} ({})", super::label(&view.label, &session));
        let socket = self.connection.identity.socket.clone();
        let preferences = cx.global::<Preferences>().clone();
        let run = cx.background_spawn(async move {
            if let SessionForward::SshAgent(agent) = &mut forward {
                *agent = ssh_agent(&preferences)?;
            }
            operations::run_session_forward(&socket, &session, forward).await
        });
        let id = uuid::Uuid::new_v4();
        let origin = self.connection.identity.id;
        let watch = cx.spawn(async move |ui, cx| {
            let result = run.await;
            let _ = ui.update(cx, |ui, cx| {
                if let Some(host) = ui.host_connection_mut(origin) {
                    host.port_forwards.update(cx, |forwards, cx| {
                        forwards.session_forwards.remove(&id);
                        cx.notify();
                    });
                    if let Err(error) = result {
                        host.session.notice = Some(format!("{error:#}"));
                    }
                    cx.notify();
                }
            });
        });
        self.connection.port_forwards.update(cx, |forwards, cx| {
            forwards.session_forwards.insert(id, (label, watch));
            cx.notify();
        });
    }

    fn forward_port(
        &mut self,
        forward: ForwardCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (target, port) = match forward {
            ForwardCommand::New => {
                self.open_sheet(Sheet::Ports(PortDialog::Target), String::new(), window, cx);
                return;
            }
            ForwardCommand::Picker => {
                self.connection
                    .port_forwards
                    .update(cx, |forwards, _| forwards.prune());
                self.open_sheet(Sheet::Ports(PortDialog::Forward), String::new(), window, cx);
                return;
            }
            ForwardCommand::Close(close) => {
                let request = self.take_host_request();
                let Some(forward) = close.as_deref().and_then(|url| {
                    self.connection
                        .port_forwards
                        .update(cx, |forwards, _| forwards.remove(url))
                }) else {
                    let result: Result<()> =
                        Err(anyhow!("This window does not own that port forward."));
                    reply(request, &result, Value::Null);
                    return;
                };
                let task = crate::workspace::forwards::close_entries(vec![forward], cx);
                cx.spawn_in(window, async move |_, _| {
                    task.await;
                    reply(request, &Ok(()), Value::Null)
                })
                .detach();
                return;
            }
            ForwardCommand::Open { target, local_port } => (target, local_port),
        };
        let request = self.take_host_request();
        let session = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
            .map(|v| v.session_id.clone());
        let forwards = self.connection.port_forwards.downgrade();
        let origin = self.connection.identity.id;
        let endpoint = self.connection.port_forwards.read(cx).endpoint.clone();
        let task = cx.background_spawn(async move {
            let session = session.context("Select a session for the forward")?;
            let target = target.context("Choose a target port or host:port")?;
            endpoint.open(
                session,
                &target,
                crate::workspace::forwards::LocalBind::Port(port.map_err(anyhow::Error::msg)?),
            )
        });
        let handle = window.window_handle();
        cx.spawn(async move |_, cx| {
            let result = task.await;
            let outcome = cx
                .update(|cx| {
                    let outcome = result.and_then(|entry| {
                        let Some(forwards) = forwards.upgrade() else {
                            drop(crate::workspace::forwards::close_entries(vec![entry], cx));
                            return Err(anyhow!("The originating host disconnected"));
                        };
                        let url = entry.forward.url.clone();
                        let target = entry.forward.target.clone();
                        forwards.update(cx, |forwards, _| forwards.add(entry));
                        Ok((url, target))
                    });
                    if let Some(handle) = handle.downcast::<Self>() {
                        let _ = handle.update(cx, |ui, _, cx| {
                            if let Some(host) = ui.host_connection_mut(origin) {
                                host.session.notice = Some(match &outcome {
                                    Ok((url, target)) => format!("{url} forwards to {target}"),
                                    Err(error) => format!("{error:#}"),
                                });
                                cx.notify();
                            }
                        });
                    }
                    outcome.map(|(url, _)| url)
                })
                .and_then(|result| result);
            let value = outcome
                .as_ref()
                .map(|url| json!({"url":url}))
                .unwrap_or_default();
            reply(request, &outcome, value);
        })
        .detach();
    }
}

fn session_endpoints(host: &SavedHost) -> (String, Vec<String>) {
    (
        host.label.clone(),
        host.desktop_endpoints().cloned().collect(),
    )
}

fn same_layout_host(left: &str, right: &str) -> bool {
    use rex_client::remote::hosts::desktop_address;
    desktop_address(left).is_ok_and(|left| desktop_address(right).is_ok_and(|right| left == right))
}
