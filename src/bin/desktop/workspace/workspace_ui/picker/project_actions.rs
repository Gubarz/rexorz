//! Workspace integration for project discovery, editing and opening sessions.
use super::navigation::{Navigator, Scope};
use super::projects::{Action, Completion, Discovery, Host, Operation, ProjectDialog, ProjectList};
use super::{
    Chrome, HostConnection, Picker, Preferences, Sheet, WorkspaceUi, choice_list, choice_row,
    run_file_task,
};
use crate::workspace::projects::{self, Catalog, DISCOVERY_LIMIT, MAX_ROOTS, SCAN_LIMIT};
use anyhow::{Context as _, Result};
use gpui::{
    AppContext, Context, Div, ParentElement, StatefulInteractiveElement, Styled, Window, div, rgb,
};
use std::{collections::BTreeSet, path::PathBuf, time::Duration};

struct ProjectHost {
    key: String,
    local: bool,
    socket: PathBuf,
    terminal: Option<(String, String)>,
}

impl ProjectHost {
    fn new(host: &HostConnection) -> Self {
        let terminal = host.session.state.as_ref().and_then(|state| {
            state
                .view
                .iter()
                .chain(
                    state
                        .sessions
                        .iter()
                        .filter_map(|session| state.session_view(&session.session_id)),
                )
                .find_map(|view| {
                    Some((
                        view.session_id.clone(),
                        projects::first_terminal(view)?.to_owned(),
                    ))
                })
        });
        Self {
            key: host.identity.canonical_key.clone(),
            local: Self::is_local(host),
            socket: host.identity.socket.clone(),
            terminal,
        }
    }

    fn is_local(host: &HostConnection) -> bool {
        host.identity.is_local()
            && host
                .session
                .state
                .as_ref()
                .is_some_and(|state| state.server.same_account_server_peer)
    }

    fn children(self, roots: &BTreeSet<String>) -> Discovery {
        let children = if self.local {
            roots
                .iter()
                .take(MAX_ROOTS)
                .flat_map(|root| projects::local_children(root))
                .take(DISCOVERY_LIMIT)
                .collect()
        } else {
            run_file_task(async { anyhow::Ok(self.remote_children(roots).await) })
                .unwrap_or_default()
        };
        Discovery::Children(self.key, children)
    }

    async fn remote_children(&self, roots: &BTreeSet<String>) -> BTreeSet<String> {
        let Some((session, block)) = &self.terminal else {
            return BTreeSet::new();
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        let mut children = BTreeSet::new();
        for root in roots.iter().take(MAX_ROOTS) {
            let Ok(root) = projects::normalize(root) else {
                continue;
            };
            let list =
                rex_api::files::list_directories(&self.socket, session, block, &root, SCAN_LIMIT);
            match tokio::time::timeout_at(deadline, list).await {
                Ok(Ok(directory)) => children.extend(
                    directory
                        .entries
                        .into_iter()
                        .filter(|entry| {
                            entry.directory && !entry.symlink && !entry.name.starts_with('.')
                        })
                        .filter_map(|entry| projects::normalize(&entry.path).ok())
                        .take(DISCOVERY_LIMIT.saturating_sub(children.len())),
                ),
                Ok(Err(_)) => (),
                Err(_) => break,
            }
            if children.len() >= DISCOVERY_LIMIT {
                break;
            }
        }
        children
    }

    fn run(self, operation: Operation, startup: Option<&[String]>) -> Result<Completion> {
        match operation {
            Operation::Edit { setting, dir, add } => {
                if add
                    && !self.local
                    && let Some((session, block)) = &self.terminal
                {
                    let path = projects::normalize(&dir)?;
                    run_file_task(projects::validate_remote_directory(
                        &self.socket,
                        session,
                        block,
                        &path,
                    ))?;
                }
                projects::edit(&self.key, self.local, setting, &dir, add)?;
                Ok(Completion::Edited)
            }
            Operation::Open(dir) => projects::open_session(
                &self.socket,
                &self.key,
                self.local,
                self.terminal
                    .as_ref()
                    .map(|(session, block)| (session.as_str(), block.as_str())),
                &dir,
                startup,
            )
            .map(Completion::Opened),
        }
    }
}

impl Sheet {
    pub(super) fn projects(&self) -> Option<&ProjectList> {
        match self {
            Self::Sessions(projects)
            | Self::SessionMenu { projects, .. }
            | Self::Navigate(Navigator {
                scope: Scope::Browse { projects, .. },
                ..
            }) => Some(projects),
            Self::Projects(dialog) if dialog.is_list() => Some(&dialog.list),
            _ => None,
        }
    }

    pub(super) fn projects_mut(&mut self) -> Option<&mut ProjectList> {
        match self {
            Self::Sessions(projects)
            | Self::SessionMenu { projects, .. }
            | Self::Navigate(Navigator {
                scope: Scope::Browse { projects, .. },
                ..
            }) => Some(projects),
            Self::Projects(dialog) => Some(&mut dialog.list),
            _ => None,
        }
    }
}

impl WorkspaceUi {
    pub(super) fn project_hosts(&self) -> impl Iterator<Item = &HostConnection> {
        self.host_connections()
            .filter(|host| !host.identity.read_only && host.session.commands.is_some())
    }

    pub(super) fn project_sources(&self) -> impl Iterator<Item = Host<'_>> {
        self.project_hosts().map(|host| Host {
            id: host.identity.id,
            key: &host.identity.canonical_key,
            name: &host.identity.name,
        })
    }

    fn update_projects(
        &mut self,
        id: uuid::Uuid,
        update: Discovery,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(picker) = self.picker.as_ref() else {
            return false;
        };
        let Some(projects) = picker.kind.projects() else {
            return false;
        };
        let selected = if matches!(picker.kind, Sheet::Projects(_)) {
            None
        } else {
            self.navigation_rows(picker, cx)
                .into_iter()
                .nth(projects.chosen)
                .map(|row| row.selection)
        };
        let Some(projects) = self
            .picker
            .as_mut()
            .and_then(|picker| picker.kind.projects_mut())
        else {
            return false;
        };
        if !projects.apply(id, update) {
            return false;
        }
        if let Some(selected) = selected
            && let Some(picker) = &self.picker
        {
            let rows = self.navigation_rows(picker, cx);
            if let Some(picker) = &mut self.picker
                && let Some(projects) = picker.kind.projects_mut()
                && let Some(index) = projects.reconcile(&selected, &rows)
            {
                picker.scroll.scroll_to_item(index);
            }
        }
        cx.notify();
        true
    }

    pub(super) fn load_projects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hosts: Vec<_> = self.project_hosts().map(ProjectHost::new).collect();
        if hosts.is_empty() {
            return;
        }
        let Some(picker) = &mut self.picker else {
            return;
        };
        let discover = !matches!(picker.kind, Sheet::Projects(_));
        let Some(projects) = picker.kind.projects_mut() else {
            return;
        };
        let id = projects.start_load();
        let load = cx.background_spawn(async { Catalog::load() });
        cx.spawn_in(window, async move |view, cx| {
            let catalog = load.await;
            let scans = view
                .update_in(cx, |ui, _, cx| {
                    let roots: Vec<_> = hosts
                        .into_iter()
                        .filter_map(|host| {
                            let roots = &catalog.as_ref().ok()?.host(&host.key)?.roots;
                            (discover && !roots.is_empty()).then(|| (host, roots.clone()))
                        })
                        .collect();
                    if !ui.update_projects(id, Discovery::Catalog(catalog, roots.len()), cx) {
                        return Vec::new();
                    }
                    roots
                        .into_iter()
                        .map(|(host, roots)| {
                            cx.background_spawn(async move { host.children(&roots) })
                        })
                        .collect()
                })
                .unwrap_or_default();
            for scan in scans {
                let update = scan.await;
                let applied = view
                    .update_in(cx, |ui, _, cx| ui.update_projects(id, update, cx))
                    .unwrap_or(false);
                if !applied {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn choose_project(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (host_id, operation) = match action {
            Action::Back => {
                return self.open_sheet(
                    Sheet::Sessions(ProjectList::default()),
                    String::new(),
                    window,
                    cx,
                );
            }
            Action::Manage => {
                return self.open_sheet(
                    Sheet::Projects(ProjectDialog::default()),
                    String::new(),
                    window,
                    cx,
                );
            }
            Action::EnterPath(host, setting) => {
                return self.open_sheet(
                    Sheet::Projects(ProjectDialog::path(host, setting)),
                    String::new(),
                    window,
                    cx,
                );
            }
            Action::Run(host, operation) => (host, operation),
        };
        let host = self
            .project_hosts()
            .find(|host| host.identity.id == host_id)
            .map(ProjectHost::new);
        let Some(projects) = self.picker.as_mut().and_then(|p| p.kind.projects_mut()) else {
            return;
        };
        let Some(id) = projects.begin() else { return };
        let startup = match operation {
            Operation::Open(_) => cx.global::<Preferences>().startup_command(),
            Operation::Edit { .. } => None,
        };
        cx.notify();
        let task = cx.background_spawn(async move {
            host.context("That Rex host disconnected")?
                .run(operation, startup.as_deref())
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(picker) = &mut ui.picker else { return };
                let picker_id = picker.id;
                let Some(projects) = picker.kind.projects_mut() else {
                    return;
                };
                match projects.finish(id, result) {
                    Some(Completion::Edited) => ui.open_sheet(
                        Sheet::Projects(ProjectDialog::default()),
                        String::new(),
                        window,
                        cx,
                    ),
                    Some(Completion::Opened(session)) => {
                        let socket = ui
                            .project_hosts()
                            .find(|host| host.identity.id == host_id)
                            .map(|host| host.identity.socket.clone())
                            .context("That Rex host disconnected");
                        match socket.and_then(|socket| {
                            ui.open_host_here(socket, Some(session), false, false, window, cx)
                        }) {
                            Ok(()) => ui.close_sheet(window, cx),
                            Err(error) => {
                                if let Some(projects) = ui
                                    .picker
                                    .as_mut()
                                    .filter(|p| p.id == picker_id)
                                    .and_then(|p| p.kind.projects_mut())
                                {
                                    projects.error = Some(format!("{error:#}"));
                                }
                            }
                        }
                    }
                    None => (),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl ProjectDialog {
    pub(super) fn content<'a>(
        &self,
        picker: &Picker,
        hosts: impl Iterator<Item = Host<'a>>,
        notice: Option<String>,
        c: Chrome,
        cx: &mut Context<WorkspaceUi>,
    ) -> Div {
        let mut menu = div();
        if let Some(notice) = notice {
            menu = menu.child(div().px_3().py_2().text_color(rgb(c.muted)).child(notice));
        }
        if self.list.busy() {
            menu = menu.child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(rgb(c.muted))
                    .child("Updating projects…"),
            );
        }
        if self.is_list() {
            let mut list = choice_list(&picker.scroll);
            let settings = self.rows(hosts, picker.field.text());
            if settings.is_empty() {
                list = list.child(div().p_2().text_color(rgb(c.muted)).child("No matches"));
            }
            for (i, (title, action)) in settings.into_iter().enumerate() {
                list = list.child(
                    choice_row(i, self.list.chosen == i, c)
                        .child(div().flex_1().min_w_0().truncate().child(title))
                        .on_click(cx.listener(move |ui, _, window, cx| {
                            ui.choose_project(action.clone(), window, cx);
                        })),
                );
            }
            menu = menu.child(list);
        }
        menu
    }
}

impl ProjectList {
    pub(super) fn notice<'a>(
        &self,
        hosts: impl Iterator<Item = &'a HostConnection>,
    ) -> Option<String> {
        if let Some(error) = &self.error {
            return Some(error.clone());
        }
        let unavailable: Vec<_> = hosts
            .filter(|host| !ProjectHost::is_local(host))
            .filter(|host| self.has_roots(&host.identity.canonical_key))
            .filter(|host| ProjectHost::new(host).terminal.is_none())
            .map(|host| host.identity.name.as_str())
            .collect();
        (!unavailable.is_empty()).then(|| {
            format!(
                "Open a terminal on {} to discover projects from roots.",
                unavailable.join(", ")
            )
        })
    }
}
