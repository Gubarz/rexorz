//! Commands that create, forward to, pair with or restart the selected host.
use super::*;
use crate::workspace::hosts::{RemoteHosts, ssh_agent};
use anyhow::{Context as _, Result, anyhow};
use rex_api::{prompt::PerformRequest, workspace::LayoutAction};
use rex_client::remote::{hosts::SavedHost, operations};

type Pending = Option<(WorkspaceCommands, PerformRequest)>;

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
    pub(super) fn can_host_action(&self, action: &str, _args: &Value) -> Option<bool> {
        let writable =
            !self.connection.identity.read_only && self.connection.session.commands.is_some();
        Some(match action {
            "client.server.restart" => {
                cfg!(target_os = "linux")
                    && writable
                    && self.connection.identity.is_local()
                    && self.connection.session.state.as_ref()?.server.pid.is_some()
            }
            "client.pair_device" => {
                writable
                    && self
                        .connection
                        .session
                        .state
                        .as_ref()?
                        .server
                        .supports_device_pairing()
            }
            "client.host.forward_port" => {
                writable && self.connection.session.state.as_ref()?.view.is_some()
            }
            "pane.split.on_host" => {
                writable
                    && self.active_id().is_some()
                    && self.connection.session.state.as_ref()?.server.api_revision >= 45
            }
            "client.host.close_port_forward" => true,
            "client.host.listening_ports" => self.listening_ports_available(None),
            "client.host.disconnect" => self
                .host_connections()
                .any(|host| !host.identity.is_local()),
            "session.new.on_host" => !self.connection.identity.read_only,
            _ => return None,
        })
    }

    pub(super) fn perform_host_action(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            "client.host.disconnect" => {
                if args.get("host_id").is_none() && args.get("host").is_none() {
                    self.open_sheet(Sheet::DisconnectHost, String::new(), window, cx);
                    return true;
                }
                let address = args["host"].as_str();
                let key = address
                    .and_then(|value| rex_client::remote::hosts::desktop_address(value).ok());
                let pending = self
                    .connection
                    .session
                    .commands
                    .clone()
                    .zip(self.external_call.take());
                let target = self
                    .host_connections()
                    .find(|host| {
                        !host.identity.is_local()
                            && (args["host_id"].as_u64() == Some(host.identity.id.0)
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
            "session.new.on_host"
                if args.get("host").is_none()
                    && args.get("saved_host").is_none()
                    && args["local"] != true =>
            {
                self.open_sheet(Sheet::NewSessionHost, String::new(), window, cx)
            }
            "session.new.on_host" => self.new_host_session(args, window, cx),
            "pane.split.on_host" => {
                if let Some(host) = args["host"].as_str() {
                    let Some(block) = self.active_id().map(str::to_owned) else {
                        return true;
                    };
                    let direction = match args["direction"].as_str() {
                        Some("left") => Direction::Left,
                        Some("up") => Direction::Up,
                        Some("down") => Direction::Down,
                        _ => Direction::Right,
                    };
                    self.send(
                        WorkspaceAction::Layout(LayoutAction::SplitOnHost {
                            block,
                            host: host.to_owned(),
                            direction,
                        }),
                        cx,
                    );
                } else {
                    self.open_sheet(Sheet::SplitHost, String::new(), window, cx);
                }
            }
            "client.host.close_port_forward" => {
                self.open_sheet(Sheet::CloseForwards, String::new(), window, cx)
            }
            "client.host.listening_ports" => self.show_listening_ports(None, window, cx),
            "client.host.forward_port" if args["new"] == true => {
                self.open_sheet(Sheet::ForwardTarget, String::new(), window, cx)
            }
            "client.host.forward_port"
                if args.get("close").is_some() || args.get("target").is_some() =>
            {
                self.forward_port(args, window, cx)
            }
            "client.host.forward_port" => {
                self.connection
                    .port_forwards
                    .update(cx, |forwards, _| forwards.prune());
                self.open_sheet(Sheet::ForwardPort, String::new(), window, cx)
            }
            "client.pair_device" => {
                let result =
                    crate::workspace::pairing::open(self.connection.identity.socket.clone(), cx);
                reply(
                    self.connection
                        .session
                        .commands
                        .clone()
                        .zip(self.external_call.take()),
                    &result,
                    Value::Null,
                );
                if let Err(error) = result {
                    self.connection_notice(Some(format!("{error:#}")), cx);
                }
            }
            "client.server.restart" => {
                let Some(state) = self.connection.session.state.as_ref() else {
                    return true;
                };
                let Some(pid) = state.server.pid else {
                    return true;
                };
                let socket = self.connection.identity.socket.clone();
                let mut detail =
                    "Restarting stops terminal programs.\nSaved sessions restore if enabled."
                        .to_owned();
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
            _ => return false,
        }
        true
    }

    fn new_host_session(&mut self, args: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let request = self
            .connection
            .session
            .commands
            .clone()
            .zip(self.external_call.take());
        let local = args["local"] == true;
        let local_socket = self
            .host_connections()
            .find(|host| host.identity.is_local())
            .map(|host| host.identity.socket.clone());
        let startup = cx.global::<Preferences>().startup_command();
        let preferences = cx.global::<Preferences>().clone();
        let layout = args["layout"].as_str().map(str::to_owned);
        let cwd = self.layout_cwd();
        let source = self.connection.identity.canonical_key.clone();
        let source_local = self.connection.identity.is_local();
        let endpoint = (|| -> Result<(String, Vec<String>)> {
            if local {
                return Ok(("Local".into(), Vec::new()));
            }
            let catalog = cx.global::<RemoteHosts>();
            let saved = if let Some(value) = args.get("saved_host") {
                Some(serde_json::from_value::<SavedHost>(value.clone())?)
            } else {
                let input = args["host"].as_str().context("Choose a remote host")?;
                if let Some(host) = catalog.saved_host(input) {
                    Some(host.clone())
                } else {
                    return Ok((input.to_owned(), vec![input.to_owned()]));
                }
            };
            let host = saved.context("Choose a remote host")?;
            Ok((
                host.label.clone(),
                host.desktop_endpoints().cloned().collect(),
            ))
        })();
        let (label, candidates) = match endpoint {
            Ok(host) => host,
            Err(error) => {
                self.connection_notice(Some(format!("{error:#}")), cx);
                reply(request, &Err::<(), _>(error), Value::Null);
                return;
            }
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
                let mut error = anyhow!("No supported endpoint is configured for {label}");
                for address in candidates {
                    match crate::workspace::hosts::connect_workspace_endpoint(
                        &address,
                        &agent,
                        progress.clone(),
                    ) {
                        Ok(connected) => {
                            tunnel = Some(connected);
                            break;
                        }
                        Err(failure) if !rex_client::remote::hosts::is_web_address(&address) => {
                            return Err(failure);
                        }
                        Err(failure) => error = failure,
                    }
                }
                let connected = tunnel.as_ref().ok_or(error)?;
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
                preferences.text(crate::settings::options::terminal::DEFAULT_FOLDER),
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

    fn forward_port(&mut self, args: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let request = self
            .connection
            .session
            .commands
            .clone()
            .zip(self.external_call.take());
        if let Some(close) = args.get("close") {
            let Some(forward) = close.as_str().and_then(|url| {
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
        let target = args
            .get("target")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let port = args
            .get("local_port")
            .map(|v| {
                v.as_u64()
                    .and_then(|p| u16::try_from(p).ok())
                    .context("Local port must be between 0 and 65535")
            })
            .transpose();
        let task = cx.background_spawn(async move {
            let session = session.context("Select a session for the forward")?;
            let target = target.context("Choose a target port or host:port")?;
            endpoint.open(
                session,
                &target,
                crate::workspace::forwards::LocalBind::Port(port?),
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

fn same_layout_host(left: &str, right: &str) -> bool {
    use rex_client::remote::hosts::desktop_address;
    desktop_address(left).is_ok_and(|left| desktop_address(right).is_ok_and(|right| left == right))
}
