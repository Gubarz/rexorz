use super::*;
use crate::workspace::hosts::{self, RemoteHosts};

pub(super) struct HostEdit {
    original: SavedHost,
    label: String,
    addresses: Vec<String>,
    selected: usize,
}

#[derive(Clone, Copy)]
enum AddressAction {
    Select(usize),
    Add,
    Remove,
    MakeFirst,
    Continue,
}

impl HostEdit {
    fn store_address(&mut self, value: &str) -> anyhow::Result<()> {
        if value.is_empty() && self.addresses.is_empty() && self.original.has_pairing() {
            return Ok(());
        }
        let address = rex_client::remote::hosts::desktop_address(value)?;
        anyhow::ensure!(
            rex_client::remote::hosts::paired_server_id(&address).is_none(),
            "Pair devices through Add Remote Host."
        );
        for (i, existing) in self.addresses.iter().enumerate() {
            if self.selected != i
                && rex_client::remote::hosts::desktop_address(existing)
                    .ok()
                    .as_ref()
                    == Some(&address)
            {
                anyhow::bail!("Already listed as address {}.", i + 1);
            }
        }
        if let Some(current) = self.addresses.get_mut(self.selected) {
            if current.as_str() != value {
                *current = address;
            }
        } else {
            self.addresses.push(address);
        }
        Ok(())
    }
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
        let addresses = host.editable_endpoints().cloned().collect();
        self.open_sheet(Sheet::HostLabel, host.label.clone(), window, cx);
        if let Some(picker) = self.picker.as_mut().filter(|p| p.kind == Sheet::HostLabel) {
            picker.host_edit = Some(HostEdit {
                label: host.label.clone(),
                original: host,
                addresses,
                selected: 0,
            });
        }
    }

    pub(super) fn advance_host_edit(
        &mut self,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        if picker.kind == Sheet::EditAddress {
            self.change_address(AddressAction::Continue, window, cx);
            return;
        }
        if value.is_empty() {
            return;
        }
        let Some(mut edit) = picker.host_edit.take() else {
            return;
        };
        edit.label = value;
        self.show_address(edit, window, cx);
    }

    fn show_address(&mut self, edit: HostEdit, window: &mut Window, cx: &mut Context<Self>) {
        self.open_sheet(
            Sheet::EditAddress,
            edit.addresses
                .get(edit.selected)
                .cloned()
                .unwrap_or_default(),
            window,
            cx,
        );
        if let Some(picker) = self.picker.as_mut() {
            picker.host_edit = Some(edit);
        }
    }

    fn change_address(
        &mut self,
        action: AddressAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = self.picker.as_mut() else {
            return;
        };
        let Some(mut edit) = picker.host_edit.take() else {
            return;
        };
        if !matches!(action, AddressAction::Remove)
            && let Err(error) = edit.store_address(picker.query.trim())
        {
            picker.key_error = Some(format!("{error:#}"));
            picker.host_edit = Some(edit);
            cx.notify();
            return;
        }
        match action {
            AddressAction::Remove => {
                edit.addresses.remove(edit.selected);
                edit.selected = edit.selected.min(edit.addresses.len().saturating_sub(1));
            }
            AddressAction::Select(index) => edit.selected = index,
            AddressAction::Add => {
                edit.selected = edit.addresses.len();
                edit.addresses.push(String::new());
            }
            AddressAction::MakeFirst => {
                edit.addresses[..=edit.selected].rotate_right(1);
                edit.selected = 0;
            }
            AddressAction::Continue => {
                self.open_sheet(Sheet::EditIcon, String::new(), window, cx);
                if let Some(picker) = self.picker.as_mut() {
                    picker.host_edit = Some(edit);
                }
                return;
            }
        }
        self.show_address(edit, window, cx);
    }

    pub(super) fn address_controls(
        &self,
        edit: &HostEdit,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let i = edit.selected;
        let count = edit.addresses.len();
        let mut controls = div().flex().flex_col().gap_1().px_2().py_1();
        if edit.original.has_pairing() {
            controls = controls.child(
                div()
                    .text_color(rgb(c.muted))
                    .child("The paired connection stays available as a fallback."),
            );
        }
        if count == 0 {
            return controls;
        }
        let mut row = div()
            .flex()
            .items_center()
            .gap_1()
            .child(div().flex_1().child(format!("{} of {}", i + 1, count)));
        for (label, action, visible) in [
            ("←", AddressAction::Select(i.saturating_sub(1)), i > 0),
            ("→", AddressAction::Select(i + 1), i + 1 < count),
            ("Make First", AddressAction::MakeFirst, i > 0),
            ("Add", AddressAction::Add, true),
            (
                "Remove",
                AddressAction::Remove,
                count > 1 || edit.original.has_pairing(),
            ),
        ] {
            if visible {
                row = row.child(
                    div()
                        .id(label)
                        .cursor_pointer()
                        .rounded(px(5.))
                        .bg(rgb(c.selected))
                        .px_2()
                        .py_1()
                        .child(label)
                        .on_click(cx.listener(move |ui, _, window, cx| {
                            ui.change_address(action, window, cx)
                        })),
                );
            }
        }
        controls.child(row)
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
                &edit.addresses,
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

#[test]
fn editing_a_fallback_preserves_the_primary_and_checks_normalized_duplicates() {
    let original: SavedHost = serde_json::from_value(json!({
        "id": "host:lab",
        "label": "Lab",
        "endpoints": ["https://lab.example", "ssh://backup"]
    }))
    .unwrap();
    let mut edit = HostEdit {
        label: original.label.clone(),
        addresses: original.endpoints.clone(),
        original,
        selected: 1,
    };
    assert!(edit.store_address("https://lab.example/").is_err());
    assert!(
        edit.store_address("pair://0123456789abcdef0123456789abcdef")
            .is_err()
    );
    assert_eq!(edit.addresses, edit.original.endpoints);
    edit.store_address("standby").unwrap();
    assert_eq!(edit.addresses, ["https://lab.example", "ssh://standby"]);
}
