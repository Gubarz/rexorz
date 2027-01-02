use super::{HostDialog, HostList, Pending, Picker, Sheet, Stage, WorkspaceUi, hosts};
use crate::workspace::workspace_ui::run_file_task;
use gpui::{Context, Window, prelude::*};
use rex_client::remote::hosts::{HostCatalog, discover_desktop_address, pair_host, saved_hosts};
use rex_config::hosts::SavedHost;
use serde::Deserialize;
use std::path::Path;
use uuid::Uuid;

fn server_hosts(socket: &Path) -> anyhow::Result<HostCatalog> {
    #[derive(Deserialize)]
    struct Reply {
        hosts: Option<Vec<SavedHost>>,
    }

    let reply = run_file_task(rex_api::raw::call_api(
        socket,
        "rexorz",
        "hosts.list",
        None,
        serde_json::json!({}),
    ))?;
    let hosts = Reply::deserialize(reply)?.hosts.unwrap_or_default();
    anyhow::ensure!(!hosts.is_empty(), "This server has no saved hosts.");
    Ok(HostCatalog {
        hosts,
        warnings: Vec::new(),
    })
}

impl HostDialog {
    pub(in crate::workspace::workspace_ui::picker) fn load(
        &mut self,
        socket: &Path,
        window: &mut Window,
        cx: &mut Context<WorkspaceUi>,
    ) {
        let Stage::List(purpose, _) = self.stage else {
            return;
        };
        if purpose == HostList::Disconnect {
            return;
        }
        let id = Uuid::new_v4();
        let split = purpose == HostList::Split;
        let socket = socket.to_owned();
        let job = cx.background_spawn(async move {
            if split {
                server_hosts(&socket)
            } else {
                saved_hosts()
            }
        });
        let task = cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = view.update_in(cx, |ui, _, cx| {
                let Some(picker) = ui.picker.as_mut() else {
                    return;
                };
                let Some(Stage::List(_, catalog)) = Self::complete(picker, id) else {
                    return;
                };
                match result {
                    Ok(response) if split => *catalog = response.hosts,
                    Ok(response) => {
                        hosts::update_saved_hosts(response.hosts, cx);
                        *catalog = cx.global::<hosts::RemoteHosts>().saved.clone();
                        if !response.warnings.is_empty() {
                            ui.connection.session.notice = Some(response.warnings.join("\n"));
                        }
                    }
                    Err(error) if split => picker.key_error = Some(error.to_string()),
                    Err(error) => ui.connection.session.notice = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        });
        self.pending = Some(Pending {
            id,
            _task: task,
            progress: None,
        });
    }

    fn complete(picker: &mut Picker, id: Uuid) -> Option<&mut Stage> {
        let Sheet::Host(dialog) = &mut picker.kind else {
            return None;
        };
        dialog.pending.take_if(|request| request.id == id)?;
        Some(&mut dialog.stage)
    }

    pub(in crate::workspace::workspace_ui::picker) fn progress(
        &mut self,
        id: Uuid,
        detail: String,
    ) -> bool {
        let Some(request) = self.pending.as_mut().filter(|request| request.id == id) else {
            return false;
        };
        request.progress = Some(detail);
        true
    }

    pub(super) fn discover_host(
        &mut self,
        input: String,
        window: &mut Window,
        cx: &mut Context<WorkspaceUi>,
    ) {
        let id = Uuid::new_v4();
        let progress = hosts::connection_progress(Some(id), window, cx);
        let job = cx.background_spawn(async move {
            let result = discover_desktop_address(&input, progress);
            (input, result)
        });
        let task = cx.spawn_in(window, async move |view, cx| {
            let (input, result) = job.await;
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(picker) = ui.picker.as_mut() else {
                    return;
                };
                let Some(Stage::Address { .. }) = Self::complete(picker, id) else {
                    return;
                };
                if picker.field.text().trim() != input {
                    cx.notify();
                    return;
                }
                match result {
                    Ok(address) => {
                        let dialog = Self {
                            stage: Stage::Label(address),
                            pending: None,
                        };
                        ui.open_sheet(Sheet::Host(dialog), String::new(), window, cx);
                    }
                    Err(error) => {
                        picker.key_error = Some(format!("{error:#}"));
                        cx.notify();
                    }
                }
            });
        });
        self.pending = Some(Pending {
            id,
            _task: task,
            progress: None,
        });
    }
}

impl Pending {
    pub(super) fn join_paired_host(
        link: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<WorkspaceUi>,
    ) -> Self {
        let id = Uuid::new_v4();
        let progress = hosts::connection_progress(Some(id), window, cx);
        let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
        let job = cx.background_spawn(async move {
            run_file_task(async {
                tokio::select! {
                    _ = cancelled => anyhow::bail!("Pairing cancelled"),
                    result = pair_host(&link, &label, progress) => result,
                }
            })?;
            saved_hosts()?
                .hosts
                .into_iter()
                .find(|host| host.label == label)
                .ok_or_else(|| {
                    anyhow::anyhow!("Paired successfully. Select the server from Remote Hosts.")
                })
        });
        let task = cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            drop(cancel);
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(picker) = ui.picker.as_mut() else {
                    return;
                };
                let Some(Stage::Pair(_)) = HostDialog::complete(picker, id) else {
                    return;
                };
                match result {
                    Ok(host) => {
                        ui.close_sheet(window, cx);
                        hosts::refresh_saved_hosts(cx);
                        hosts::open_saved_host(
                            host,
                            ui.connection.identity.read_only,
                            false,
                            window,
                            cx,
                        );
                    }
                    Err(error) => {
                        picker.key_error = Some(format!("{error:#}"));
                        cx.notify();
                    }
                }
            });
        });
        Self {
            id,
            _task: task,
            progress: Some("Requesting pairing…".into()),
        }
    }
}
