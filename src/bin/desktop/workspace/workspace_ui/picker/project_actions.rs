//! Workspace integration for project discovery, editing and opening sessions.
use super::navigation::{Navigator, Scope};
use super::projects::{Action, Host, ProjectDialog, ProjectList, ProjectRow};
use super::{
    Chrome, HostConnection, HostId, Picker, Preferences, Sheet, WorkspaceUi, choice_list,
    choice_row, run_file_task,
};
use crate::workspace::projects::{self, Catalog, DISCOVERY_LIMIT, MAX_ROOTS, SCAN_LIMIT, Setting};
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

    fn children(self, roots: &BTreeSet<String>) -> (String, BTreeSet<String>) {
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
        (self.key, children)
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

    fn projects_mut(&mut self) -> Option<&mut ProjectList> {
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
    fn project_hosts(&self) -> impl Iterator<Item = &HostConnection> {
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
        update: impl FnOnce(&mut ProjectList),
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(picker) = self.picker.as_ref().filter(|picker| picker.id == id) else {
            return false;
        };
        let selected = if matches!(picker.kind, Sheet::Projects(_)) {
            // The only settings row before loading is Back, which stays first.
            None
        } else {
            self.navigation_rows(picker, cx)
                .into_iter()
                .nth(picker.chosen)
                .map(|row| row.selection)
        };
        let Some(projects) = self
            .picker
            .as_mut()
            .and_then(|picker| picker.kind.projects_mut())
        else {
            return false;
        };
        update(projects);
        if let Some(selected) = selected
            && let Some(picker) = &self.picker
            && let Some(index) = self
                .navigation_rows(picker, cx)
                .iter()
                .position(|row| row.selection == selected)
            && let Some(picker) = &mut self.picker
            && picker.chosen != index
        {
            picker.chosen = index;
            picker.scroll.scroll_to_item(index);
        }
        cx.notify();
        true
    }

    pub(super) fn load_projects(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.picker.as_ref().map(|picker| picker.id) else {
            return;
        };
        let hosts: Vec<_> = self.project_hosts().map(ProjectHost::new).collect();
        if hosts.is_empty() {
            return;
        }
        let load = cx.background_spawn(async { Catalog::load() });
        cx.spawn_in(window, async move |view, cx| {
            let catalog = match load.await {
                Ok(catalog) => catalog,
                Err(error) => {
                    let _ = view.update_in(cx, |ui, _, cx| {
                        if let Some(picker) = ui.picker.as_mut().filter(|picker| picker.id == id) {
                            picker.key_error = Some(format!("{error:#}"));
                            cx.notify();
                        }
                    });
                    return;
                }
            };
            let scans = view
                .update_in(cx, |ui, _, cx| {
                    let Some(picker) = ui.picker.as_ref().filter(|picker| picker.id == id) else {
                        return Vec::new();
                    };
                    let scans = if !matches!(picker.kind, Sheet::Projects(_)) {
                        hosts
                            .into_iter()
                            .filter_map(|host| {
                                let roots = &catalog.host(&host.key)?.roots;
                                if roots.is_empty() {
                                    return None;
                                }
                                let roots = roots.clone();
                                Some(cx.background_spawn(async move { host.children(&roots) }))
                            })
                            .collect()
                    } else {
                        Vec::new()
                    };
                    ui.update_projects(id, |projects| projects.catalog = Some(catalog), cx);
                    scans
                })
                .unwrap_or_default();
            for scan in scans {
                let (host, children) = scan.await;
                let applied = view
                    .update_in(cx, |ui, _, cx| {
                        ui.update_projects(
                            id,
                            |projects| {
                                projects.discovered.insert(host, children);
                            },
                            cx,
                        )
                    })
                    .unwrap_or(false);
                if !applied {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn choose_project_row(
        &mut self,
        row: ProjectRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match row {
            ProjectRow::Manage => self.open_sheet(
                Sheet::Projects(ProjectDialog::default()),
                String::new(),
                window,
                cx,
            ),
            ProjectRow::Open { host, dir, .. } => self.open_project(host, dir, window, cx),
        }
    }

    pub(super) fn choose_project_setting(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Action::Back => self.open_sheet(
                Sheet::Sessions(ProjectList::default()),
                String::new(),
                window,
                cx,
            ),
            Action::EnterPath(host, setting) => self.open_sheet(
                Sheet::Projects(ProjectDialog::path(host, setting)),
                String::new(),
                window,
                cx,
            ),
            Action::Edit {
                host,
                setting,
                dir,
                add,
            } => self.edit_project(host, setting, dir, add, window, cx),
        }
    }

    fn project_task<T: Send + 'static>(
        &mut self,
        host_id: HostId,
        window: &mut Window,
        cx: &mut Context<Self>,
        task: impl FnOnce(ProjectHost) -> Result<T> + Send + 'static,
        finish: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) -> Result<()> + 'static,
    ) {
        let host = self
            .project_hosts()
            .find(|host| host.identity.id == host_id)
            .map(ProjectHost::new);
        let Some(picker) = &mut self.picker else {
            return;
        };
        let Some(projects) = picker.kind.projects_mut().filter(|projects| !projects.busy) else {
            return;
        };
        let Some(host) = host else {
            picker.key_error = Some("That Rex host disconnected".into());
            cx.notify();
            return;
        };
        let id = picker.id;
        projects.busy = true;
        picker.key_error = None;
        cx.notify();
        let task = cx.background_spawn(async move { task(host) });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(picker) = ui.picker.as_mut().filter(|picker| picker.id == id) else {
                    return;
                };
                let Some(projects) = picker.kind.projects_mut() else {
                    return;
                };
                projects.busy = false;
                if let Err(error) = result.and_then(|value| finish(ui, value, window, cx))
                    && let Some(picker) = ui.picker.as_mut().filter(|picker| picker.id == id)
                {
                    picker.key_error = Some(format!("{error:#}"));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn edit_project(
        &mut self,
        id: HostId,
        setting: Setting,
        dir: String,
        add: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.project_task(
            id,
            window,
            cx,
            move |host| {
                if add
                    && !host.local
                    && let Some((session, block)) = &host.terminal
                {
                    let path = projects::normalize(&dir)?;
                    run_file_task(projects::validate_remote_directory(
                        &host.socket,
                        session,
                        block,
                        &path,
                    ))?;
                }
                projects::edit(&host.key, host.local, setting, &dir, add)
            },
            |ui, (), window, cx| {
                ui.open_sheet(
                    Sheet::Projects(ProjectDialog::default()),
                    String::new(),
                    window,
                    cx,
                );
                Ok(())
            },
        );
    }

    fn open_project(
        &mut self,
        host_id: HostId,
        dir: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let startup = cx.global::<Preferences>().startup_command();
        self.project_task(
            host_id,
            window,
            cx,
            move |host| {
                projects::open_session(
                    &host.socket,
                    &host.key,
                    host.local,
                    host.terminal
                        .as_ref()
                        .map(|(session, block)| (session.as_str(), block.as_str())),
                    &dir,
                    startup.as_deref(),
                )
            },
            move |ui, session, window, cx| {
                let socket = ui
                    .project_hosts()
                    .find(|host| host.identity.id == host_id)
                    .context("That Rex host disconnected")?
                    .identity
                    .socket
                    .clone();
                ui.open_host_here(socket, Some(session), false, false, window, cx)?;
                ui.close_sheet(window, cx);
                Ok(())
            },
        );
    }

    pub(super) fn project_content(
        &self,
        dialog: &ProjectDialog,
        picker: &Picker,
        c: Chrome,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut menu = div();
        if let Some(notice) = self.projects_notice(&dialog.list) {
            menu = menu.child(div().px_3().py_2().text_color(rgb(c.muted)).child(notice));
        }
        if dialog.list.busy {
            menu = menu.child(
                div()
                    .px_2()
                    .py_1()
                    .text_color(rgb(c.muted))
                    .child("Updating projects…"),
            );
        }
        if dialog.is_list() {
            let mut list = choice_list(&picker.scroll);
            let settings = dialog.rows(self.project_sources(), picker.field.text());
            if settings.is_empty() {
                list = list.child(div().p_2().text_color(rgb(c.muted)).child("No matches"));
            }
            for (i, (title, action)) in settings.into_iter().enumerate() {
                list = list.child(
                    choice_row(i, picker.chosen == i, c)
                        .child(div().flex_1().min_w_0().truncate().child(title))
                        .on_click(cx.listener(move |ui, _, window, cx| {
                            ui.choose_project_setting(action.clone(), window, cx);
                        })),
                );
            }
            menu = menu.child(list);
        }
        menu
    }

    pub(super) fn projects_notice(&self, projects: &ProjectList) -> Option<String> {
        let catalog = projects.catalog.as_ref()?;
        let unavailable: Vec<_> = self
            .project_hosts()
            .filter(|host| !ProjectHost::is_local(host))
            .filter(|host| {
                catalog
                    .host(&host.identity.canonical_key)
                    .is_some_and(|p| !p.roots.is_empty())
            })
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
