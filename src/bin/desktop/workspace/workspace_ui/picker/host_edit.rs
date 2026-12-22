use super::*;
use crate::workspace::hosts::{self, RemoteHosts};

pub(super) struct HostEdit {
    original: SavedHost,
    label: String,
    address: String,
}

pub(super) fn icons(picker: &Picker) -> Vec<Choice> {
    let current = picker
        .host_edit
        .as_ref()
        .map_or("", |edit| edit.original.icon.as_str());
    let mut icons = vec![
        ("", "Default"),
        ("globe", "Globe"),
        ("server", "Server"),
        ("cloud", "Cloud"),
        ("macbook", "MacBook"),
        ("mac-mini", "Mac mini"),
        ("mac-studio", "Mac Studio"),
        ("desktop", "Desktop"),
    ];
    if !icons.iter().any(|(id, _)| *id == current) {
        icons.push((current, current));
    }
    icons.sort_by_key(|(id, _)| *id != current);
    icons
        .into_iter()
        .map(|(id, label)| Choice {
            title: label.into(),
            action: String::new(),
            args: json!(id),
        })
        .collect()
}

impl WorkspaceUi {
    pub(super) fn join_paired_host(
        &mut self,
        link: String,
        label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let id = picker.id;
        let progress = hosts::connection_progress(Some(id), window, cx);
        let (cancel, cancelled) = tokio::sync::oneshot::channel::<()>();
        let job = cx.background_spawn(async move {
            run_file_task(async {
                tokio::select! {
                    _ = cancelled => anyhow::bail!("Pairing cancelled"),
                    result = rex_client::remote::hosts::pair_host(&link, &label, progress) => result,
                }
            })?;
            let catalog = saved_hosts()?;
            catalog.hosts.into_iter().find(|host| host.label == label)
                .ok_or_else(|| anyhow::anyhow!("Paired successfully. Select the server from Remote Hosts."))
        });
        picker.key_error = None;
        picker.host_progress = Some("Requesting pairing…".into());
        picker.host_lookup = Some(cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            drop(cancel);
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(picker) = ui.picker.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                picker.host_lookup = None;
                picker.host_progress = None;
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
        }));
        cx.notify();
    }

    pub(in crate::workspace::workspace_ui) fn edit_saved_host(
        &mut self,
        host: SavedHost,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(address) = host.desktop_endpoints().next().cloned() else {
            return;
        };
        self.open_sheet(Sheet::HostLabel, host.label.clone(), window, cx);
        if let Some(picker) = self.picker.as_mut().filter(|p| p.kind == Sheet::HostLabel) {
            picker.host_edit = Some(HostEdit {
                label: host.label.clone(),
                original: host,
                address,
            });
        }
    }

    pub(super) fn advance_host_edit(
        &mut self,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if value.is_empty() {
            return;
        }
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let Some(mut edit) = picker.host_edit.take() else {
            return;
        };
        if picker.kind == Sheet::HostLabel {
            edit.label = value;
            if rex_client::remote::hosts::paired_server_id(&edit.address).is_some() {
                self.open_sheet(Sheet::EditIcon, String::new(), window, cx);
            } else {
                self.open_sheet(Sheet::EditAddress, edit.address.clone(), window, cx);
            }
        } else {
            edit.address = value;
            self.open_sheet(Sheet::EditIcon, String::new(), window, cx);
        }
        if let Some(picker) = self.picker.as_mut() {
            picker.host_edit = Some(edit);
        }
    }

    pub(super) fn commit_host_edit(
        &mut self,
        row: Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = self.picker.as_mut().and_then(|p| p.host_edit.take()) else {
            return;
        };
        self.close_sheet(window, cx);
        let job = cx.background_spawn(async move {
            rex_client::remote::hosts::edit_saved_host(
                &edit.original,
                &edit.label,
                &edit.address,
                row.args.as_str().unwrap_or_default(),
            )
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = view.update_in(cx, |ui, _, cx| {
                hosts::refresh_saved_hosts(cx);
                ui.connection_notice(result.err().map(|error| format!("{error:#}")), cx);
            });
        })
        .detach();
    }

    pub(in crate::workspace::workspace_ui) fn move_saved_host(
        &mut self,
        id: &str,
        down: bool,
        cx: &mut Context<Self>,
    ) {
        let saved = &cx.global::<RemoteHosts>().saved;
        let Some(index) = saved.iter().position(|host| host.id == id) else {
            return;
        };
        if (!down && index == 0) || (down && index + 1 == saved.len()) {
            return;
        }
        let before = saved
            .get(if down { index + 2 } else { index - 1 })
            .map(|h| h.id.clone())
            .unwrap_or_default();
        self.move_saved_host_before(id, &before, cx);
    }

    pub(in crate::workspace::workspace_ui) fn move_saved_host_before(
        &mut self,
        id: &str,
        before: &str,
        cx: &mut Context<Self>,
    ) {
        let mut saved = cx.global::<RemoteHosts>().saved.clone();
        let Some(from) = saved.iter().position(|host| host.id == id) else {
            return;
        };
        let host = saved.remove(from);
        let to = if before.is_empty() {
            saved.len()
        } else if let Some(to) = saved.iter().position(|h| h.id == before) {
            to
        } else {
            return;
        };
        if from == to {
            return;
        }
        saved.insert(to, host);
        let order = saved.iter().map(|host| host.id.clone()).collect();
        match self.write_preference(Change::HostOrder(order), cx) {
            Ok(()) => cx.update_global::<RemoteHosts, _>(|hosts, _| hosts.saved = saved),
            Err(error) => self.connection_notice(Some(format!("{error:#}")), cx),
        }
    }
}
