//! Host selection, discovery and editing in the workspace picker.
use super::host_edit::{AddressAction, HostEdit, Step};
use super::{
    Chrome, HostConnection, Picker, Preferences, Sheet, WorkspaceUi, choice_list, choice_row,
    connection_notice,
};
use crate::workspace::hosts;
use gpui::{AnyElement, App, Context, Task, Window, div, prelude::*, rgb};
use rex_client::remote::hosts::desktop_address;
use rex_commands::{
    direction::Direction,
    host::{HostCommand, HostTarget, OpenMode},
};
use rex_config::hosts::SavedHost;
use std::{cell::Cell, collections::HashSet};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::workspace::workspace_ui) enum HostList {
    Open(OpenMode),
    NewSession,
    Disconnect,
    Split,
    Edit,
    Move(bool),
    Remove,
}

#[derive(PartialEq)]
enum Stage {
    List(HostList, Vec<SavedHost>),
    Address { discover: bool },
    Label(String),
    Pair(String),
    Edit(Box<HostEdit>),
}

struct Pending {
    id: Uuid,
    _task: Task<()>,
    progress: Option<String>,
}

impl PartialEq for Pending {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

#[derive(PartialEq)]
pub(in crate::workspace::workspace_ui) struct HostDialog {
    stage: Stage,
    pending: Option<Pending>,
}

pub(super) enum Input {
    Submit,
    Saved(usize),
    Command(HostCommand),
    Address(AddressAction),
    Icon(String),
}

pub(super) enum Effect {
    Next,
    Run(HostCommand),
    Add(String, String),
    Remove(SavedHost),
    Move(String, bool),
    Saved,
    Stay,
}

impl HostList {
    fn target(self, target: HostTarget) -> HostCommand {
        match self {
            Self::Open(mode) => HostCommand::Open {
                mode,
                target: Some(target),
                read_only: None,
            },
            Self::NewSession => HostCommand::NewSession {
                target: Ok(target),
                layout: None,
            },
            _ => unreachable!(),
        }
    }

    fn rows(
        self,
        saved: &[SavedHost],
        addresses: &[String],
        connected: &HashSet<&str>,
        local: bool,
    ) -> Vec<(String, Input)> {
        let open = matches!(self, Self::Open(_) | Self::NewSession);
        let connect = self == Self::Open(OpenMode::Connect);
        let mut rows = Vec::new();
        if open && !(connect && local) {
            rows.push((
                "Local".into(),
                Input::Command(self.target(HostTarget::Local)),
            ));
        }
        for (i, host) in saved.iter().enumerate() {
            if !matches!(self, Self::Remove | Self::Split)
                && host.desktop_endpoints().next().is_none()
            {
                continue;
            }
            if connect
                && host.desktop_endpoints().any(|endpoint| {
                    desktop_address(endpoint).is_ok_and(|key| connected.contains(key.as_str()))
                })
            {
                continue;
            }
            rows.push((host.label.clone(), Input::Saved(i)));
        }
        if open || self == Self::Remove {
            for address in addresses {
                if desktop_address(address).is_ok_and(|key| {
                    (connect && connected.contains(key.as_str()))
                        || saved.iter().any(|host| host.endpoints.contains(&key))
                }) {
                    continue;
                }
                let command = if open {
                    self.target(HostTarget::Address(address.clone()))
                } else {
                    HostCommand::Remove(Some(address.clone()))
                };
                rows.push((address.clone(), Input::Command(command)));
            }
        }
        if matches!(self, Self::Open(OpenMode::Switch | OpenMode::Connect)) {
            rows.push(("Add Remote Host…".into(), Input::Command(HostCommand::Add)));
            rows.push((
                "Discover Rex Server…".into(),
                Input::Command(HostCommand::Discover),
            ));
        }
        rows
    }
}

impl HostDialog {
    pub(in crate::workspace::workspace_ui) fn list(purpose: HostList) -> Self {
        Self {
            stage: Stage::List(purpose, Vec::new()),
            pending: None,
        }
    }

    pub(in crate::workspace::workspace_ui) fn address(discover: bool) -> Self {
        Self {
            stage: Stage::Address { discover },
            pending: None,
        }
    }

    pub(in crate::workspace::workspace_ui) fn edit(host: SavedHost) -> Self {
        Self {
            stage: Stage::Edit(Box::new(HostEdit::new(host))),
            pending: None,
        }
    }

    pub(super) fn pair(link: String) -> Self {
        Self {
            stage: Stage::Pair(link),
            pending: None,
        }
    }

    pub(super) fn initial(&self) -> String {
        match &self.stage {
            Stage::Edit(edit) => edit.initial(),
            Stage::Label(address) => {
                let authority = address
                    .split_once("://")
                    .map_or(address.as_str(), |(_, host)| host)
                    .split('/')
                    .next()
                    .unwrap_or("");
                if rex_config::hosts::is_web_address(address) {
                    authority.to_owned()
                } else {
                    authority.rsplit('@').next().unwrap_or(authority).to_owned()
                }
            }
            _ => String::new(),
        }
    }

    pub(super) fn hint(&self) -> &'static str {
        match &self.stage {
            Stage::List(purpose, _) => match purpose {
                HostList::Open(OpenMode::Switch) => "Switch Host…",
                HostList::Open(OpenMode::Connect) => "Connect Host…",
                HostList::Open(OpenMode::NewWindow) => "Open Host in New Window…",
                HostList::Disconnect => "Disconnect Host…",
                HostList::Split => "Run New Pane on Host…",
                HostList::NewSession => "New Session on Host…",
                HostList::Edit => "Edit Host…",
                HostList::Move(false) => "Move Host Up",
                HostList::Move(true) => "Move Host Down",
                HostList::Remove => "Remove Host…",
            },
            Stage::Address { discover: false } => {
                "Rex host, SSH or HTTP(S) address, or pairing link"
            }
            Stage::Address { discover: true } => "Rex host name or account@host…",
            Stage::Edit(edit) if edit.step == Step::Address => "SSH, HTTP(S) or plugin address",
            Stage::Edit(edit) if edit.step == Step::Icon => "Choose a host icon to save changes",
            Stage::Edit(_) | Stage::Label(_) | Stage::Pair(_) => "Name for this host",
        }
    }

    pub(super) fn locked(&self) -> bool {
        matches!(self.stage, Stage::Pair(_)) && self.pending.is_some()
    }

    pub(super) fn button(&self) -> Option<&'static str> {
        match &self.stage {
            Stage::Address { discover: false } => Some("Connect"),
            Stage::Address { discover: true } => Some("Discover"),
            Stage::Label(_) => Some("Rename"),
            Stage::Pair(_) => Some(if self.locked() { "Cancel" } else { "Pair" }),
            Stage::Edit(edit) if edit.step != Step::Icon => Some("Next"),
            _ => None,
        }
    }

    pub(super) fn rows<'a>(
        &self,
        query: &str,
        hosts: impl Iterator<Item = &'a HostConnection>,
        cx: &App,
    ) -> Vec<(String, Input)> {
        let mut rows = match &self.stage {
            Stage::List(HostList::Disconnect, _) => hosts
                .filter(|h| !h.identity.is_local())
                .map(|host| {
                    (
                        host.identity.name.clone(),
                        Input::Command(HostCommand::Disconnect {
                            host_id: Some(host.identity.id.0),
                            host: None,
                        }),
                    )
                })
                .collect(),
            Stage::List(purpose, saved) => {
                let mut local = false;
                let mut connected = HashSet::new();
                if *purpose == HostList::Open(OpenMode::Connect) {
                    for host in hosts {
                        local |= host.identity.is_local();
                        connected.insert(host.identity.canonical_key.as_str());
                    }
                }
                purpose.rows(
                    saved,
                    &cx.global::<Preferences>().history.remote_hosts,
                    &connected,
                    local,
                )
            }
            Stage::Edit(edit) if edit.step == Step::Icon => edit.icons(),
            _ => return Vec::new(),
        };
        let query = query.to_lowercase();
        rows.retain(|(title, _)| title.to_lowercase().contains(&query));
        rows
    }

    pub(super) fn apply(
        &mut self,
        input: Input,
        text: &str,
        window: &mut Window,
        cx: &mut Context<WorkspaceUi>,
    ) -> anyhow::Result<Effect> {
        let value = text.trim();
        Ok(match (&mut self.stage, input) {
            (Stage::List(..), Input::Command(command)) => Effect::Run(command),
            (Stage::List(purpose, saved), Input::Saved(index)) => {
                anyhow::ensure!(index < saved.len(), "That host is no longer available.");
                let host = saved.swap_remove(index);
                match *purpose {
                    HostList::Edit => {
                        *self = Self::edit(host);
                        Effect::Next
                    }
                    HostList::Move(down) => Effect::Move(host.id, down),
                    HostList::Remove => Effect::Remove(host),
                    HostList::Split => Effect::Run(HostCommand::Split {
                        host: Some(host.id),
                        direction: Direction::Right,
                    }),
                    HostList::Open(_) | HostList::NewSession => {
                        Effect::Run(purpose.target(HostTarget::Saved(Box::new(host))))
                    }
                    HostList::Disconnect => unreachable!(),
                }
            }
            (Stage::Address { .. }, Input::Submit)
                if !value.is_empty() && self.pending.is_none() =>
            {
                if value.starts_with("rex://pair?") {
                    *self = Self::pair(value.to_owned());
                    Effect::Next
                } else {
                    self.discover_host(value.to_owned(), window, cx);
                    Effect::Stay
                }
            }
            (Stage::Label(address), Input::Submit) if !value.is_empty() => {
                Effect::Add(value.to_owned(), std::mem::take(address))
            }
            (Stage::Pair(link), Input::Submit) if !value.is_empty() && self.pending.is_none() => {
                self.pending = Some(Pending::join_paired_host(
                    link.clone(),
                    value.to_owned(),
                    window,
                    cx,
                ));
                Effect::Stay
            }
            (Stage::Edit(edit), Input::Submit) if edit.step == Step::Label && !value.is_empty() => {
                edit.advance_host_edit(value);
                Effect::Next
            }
            (Stage::Edit(edit), Input::Submit) if edit.step == Step::Address => {
                edit.change_address(AddressAction::Continue, value)?;
                Effect::Next
            }
            (Stage::Edit(edit), Input::Address(action)) if edit.step == Step::Address => {
                edit.change_address(action, value)?;
                Effect::Next
            }
            (Stage::Edit(edit), Input::Icon(icon)) if edit.step == Step::Icon => {
                edit.commit_host_edit(icon, window, cx);
                Effect::Saved
            }
            _ => Effect::Stay,
        })
    }

    pub(super) fn content(
        &self,
        picker: &Picker,
        rows: Vec<(String, Input)>,
        c: Chrome,
        cx: &mut Context<WorkspaceUi>,
    ) -> AnyElement {
        let mut body = div().flex().flex_col().min_h_0();
        if let Stage::Edit(edit) = &self.stage
            && edit.step == Step::Address
        {
            body = body.child(edit.address_controls(picker.id, c, cx));
        }
        if let Some(error) = &picker.key_error {
            let message = if matches!(self.stage, Stage::Address { .. }) {
                connection_notice::render("host-discovery-error", error, c)
            } else {
                div().child(error.clone()).into_any_element()
            };
            body = body.child(div().px_2().py_1().child(message));
        }
        if self.button().is_some() {
            if let Some(pending) = &self.pending {
                body = body.child(div().px_2().py_1().text_color(rgb(c.muted)).child(
                    pending.progress.as_ref().map_or_else(
                        || div().child("Looking for Rex…").into_any_element(),
                        |detail| connection_notice::render("host-discovery", detail, c),
                    ),
                ));
            }
            return body.into_any_element();
        }
        let mut list = choice_list(&picker.scroll);
        if self.pending.is_some() || rows.is_empty() {
            let label = if self.pending.is_some() {
                "Loading saved hosts…"
            } else {
                "No matches"
            };
            list = list.child(div().p_2().text_color(rgb(c.muted)).child(label));
        }
        let id = picker.id;
        for (i, (title, row)) in rows.into_iter().enumerate() {
            let row = Cell::new(Some(row));
            list = list.child(
                choice_row(i, i == picker.chosen, c)
                    .child(div().child(title))
                    .on_click(cx.listener(move |ui, _, window, cx| {
                        if ui.picker.as_ref().is_some_and(|p| p.id == id)
                            && let Some(row) = row.take()
                        {
                            ui.choose_host(row, window, cx);
                        }
                    })),
            );
        }
        body.child(list).into_any_element()
    }
}

mod requests;

#[cfg(test)]
mod tests {
    use super::{
        HostCommand, HostDialog, HostList, HostTarget, Input, OpenMode, Pending, SavedHost,
    };
    use gpui::Task;
    use std::collections::HashSet;
    use uuid::Uuid;

    #[test]
    fn connect_filters_all_active_endpoints_and_keeps_saved_indices() {
        let saved = [
            SavedHost {
                id: "host:lab".into(),
                label: "Lab".into(),
                host_id: None,
                endpoints: vec!["ssh://lab".into(), "ssh://backup".into()],
                icon: String::new(),
            },
            SavedHost {
                id: "host:other".into(),
                label: "Other".into(),
                host_id: None,
                endpoints: vec!["ssh://other".into()],
                icon: String::new(),
            },
        ];
        let rows = HostList::Open(OpenMode::Connect).rows(
            &saved,
            &["lab".into(), "other".into(), "new".into()],
            &HashSet::from(["ssh://backup"]),
            true,
        );
        assert!(matches!(rows.as_slice(), [
            (title, Input::Saved(1)),
            (_, Input::Command(HostCommand::Open {
                mode: OpenMode::Connect,
                target: Some(HostTarget::Address(address)),
                ..
            })),
            (_, Input::Command(HostCommand::Add)),
            (_, Input::Command(HostCommand::Discover)),
        ] if title == "Other" && address == "new"));
    }

    #[test]
    fn stale_progress_cannot_update_a_new_pairing() {
        let mut dialog = HostDialog::pair("rex://pair?new".into());
        assert!(!dialog.locked());
        let id = Uuid::new_v4();
        dialog.pending = Some(Pending {
            id,
            _task: Task::ready(()),
            progress: None,
        });
        assert!(dialog.locked());
        assert!(dialog.progress(id, "New".into()));
        assert!(!dialog.progress(Uuid::new_v4(), "Old".into()));
        assert_eq!(
            dialog.pending.and_then(|p| p.progress).as_deref(),
            Some("New")
        );
    }
}
