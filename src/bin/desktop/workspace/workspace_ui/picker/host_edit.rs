use super::{Chrome, WorkspaceUi, host::Input};
use crate::{
    config::preferences::Change,
    workspace::hosts::{self, RemoteHosts},
};
use gpui::{Context, Window, div, prelude::*, px, rgb};
use rex_config::hosts::SavedHost;

#[derive(PartialEq, Clone, Copy)]
pub(super) enum Step {
    Label,
    Address,
    Icon,
}

#[derive(Clone, PartialEq)]
pub(super) struct HostEdit {
    pub(super) step: Step,
    original: SavedHost,
    label: String,
    addresses: Vec<String>,
    selected: usize,
}

#[derive(Clone, Copy)]
pub(super) enum AddressAction {
    Select(usize),
    Add,
    Remove,
    MakeFirst,
    Continue,
}

impl HostEdit {
    pub(super) fn new(original: SavedHost) -> Self {
        let addresses = original.editable_endpoints().cloned().collect();
        Self {
            label: original.label.clone(),
            original,
            addresses,
            selected: 0,
            step: Step::Label,
        }
    }

    pub(super) fn initial(&self) -> String {
        match self.step {
            Step::Label => self.label.clone(),
            Step::Address => self
                .addresses
                .get(self.selected)
                .cloned()
                .unwrap_or_default(),
            Step::Icon => String::new(),
        }
    }

    pub(super) fn advance_host_edit(&mut self, label: &str) {
        self.label = label.into();
        self.step = Step::Address;
    }

    fn store_address(&mut self, value: &str) -> anyhow::Result<()> {
        if value.is_empty() && self.addresses.is_empty() && self.original.has_pairing() {
            return Ok(());
        }
        let address = rex_client::remote::hosts::desktop_address(value)?;
        anyhow::ensure!(
            rex_config::hosts::paired_server_id(&address).is_none(),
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

    pub(super) fn icons(&self) -> Vec<(String, Input)> {
        let current = self.original.icon.as_str();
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
            .map(|(id, label)| (label.into(), Input::Icon(id.into())))
            .collect()
    }

    pub(super) fn change_address(
        &mut self,
        action: AddressAction,
        value: &str,
    ) -> anyhow::Result<()> {
        if !matches!(action, AddressAction::Remove) {
            self.store_address(value)?;
        }
        match action {
            AddressAction::Remove => {
                self.addresses.remove(self.selected);
                self.selected = self.selected.min(self.addresses.len().saturating_sub(1));
            }
            AddressAction::Select(index) => self.selected = index,
            AddressAction::Add => {
                self.selected = self.addresses.len();
                self.addresses.push(String::new());
            }
            AddressAction::MakeFirst => {
                self.addresses[..=self.selected].rotate_right(1);
                self.selected = 0;
            }
            AddressAction::Continue => self.step = Step::Icon,
        }
        Ok(())
    }

    pub(super) fn address_controls(
        &self,
        id: uuid::Uuid,
        c: Chrome,
        cx: &mut Context<WorkspaceUi>,
    ) -> gpui::Div {
        let i = self.selected;
        let count = self.addresses.len();
        let mut controls = div().flex().flex_col().gap_1().px_2().py_1();
        if self.original.has_pairing() {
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
                count > 1 || self.original.has_pairing(),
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
                            if ui.picker.as_ref().is_some_and(|p| p.id == id) {
                                ui.choose_host(Input::Address(action), window, cx)
                            }
                        })),
                );
            }
        }
        controls.child(row)
    }

    pub(super) fn commit_host_edit(
        &self,
        icon: String,
        window: &mut Window,
        cx: &mut Context<WorkspaceUi>,
    ) {
        let edit = self.clone();
        let job = cx.background_spawn(async move {
            rex_client::remote::hosts::edit_saved_host(
                &edit.original,
                &edit.label,
                &edit.addresses,
                &icon,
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
}

impl WorkspaceUi {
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
        match self.write_preference(Change::HostOrder(order), None, cx) {
            Ok(()) => cx.update_global::<RemoteHosts, _>(|hosts, _| hosts.saved = saved),
            Err(error) => self.connection_notice(Some(format!("{error:#}")), cx),
        }
    }
}

#[test]
fn editing_a_fallback_preserves_the_primary_and_checks_normalized_duplicates() {
    let original: SavedHost = serde_json::from_value(serde_json::json!({
        "id": "host:lab",
        "label": "Lab",
        "endpoints": ["https://lab.example", "ssh://backup"]
    }))
    .unwrap();
    let mut edit = HostEdit {
        step: Step::Address,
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

#[test]
fn editing_a_paired_host_keeps_pairing_out_of_the_address_list() -> anyhow::Result<()> {
    let mut edit = HostEdit::new(SavedHost {
        id: "host:lab".into(),
        label: "Lab".into(),
        endpoints: vec![
            "pair://0123456789abcdef0123456789abcdef".into(),
            "ssh://lab".into(),
        ],
        host_id: None,
        icon: "server".into(),
    });
    edit.advance_host_edit("New name");
    assert_eq!(edit.initial(), "ssh://lab");
    edit.change_address(AddressAction::Remove, "")?;
    assert!(edit.addresses.is_empty());
    edit.change_address(AddressAction::Continue, "")?;
    assert!(matches!(edit.step, Step::Icon));
    assert!(matches!(edit.icons().first(), Some((_, Input::Icon(icon))) if icon == "server"));
    assert!(edit.original.has_pairing());
    Ok(())
}
