use super::*;
use crate::workspace::projects::{self, Catalog, DISCOVERY_LIMIT, MAX_ROOTS, SCAN_LIMIT, Setting};
use anyhow::{Context as _, Result};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct ProjectPicker {
    catalog: Option<Catalog>,
    discovered: BTreeMap<String, BTreeSet<String>>,
    busy: bool,
}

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

fn projects_choice(title: impl Into<String>, action: &str, args: Value) -> Choice {
    Choice {
        title: title.into(),
        action: action.into(),
        args,
    }
}

impl WorkspaceUi {
    fn project_hosts(&self) -> impl Iterator<Item = &HostConnection> {
        self.host_connections()
            .filter(|host| !host.identity.read_only && host.session.commands.is_some())
    }

    fn update_projects(
        &mut self,
        id: uuid::Uuid,
        update: impl FnOnce(&mut ProjectPicker),
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(picker) = self.picker.as_ref().filter(|picker| picker.id == id) else {
            return false;
        };
        let index = picker.chosen;
        let selected = self.choices(cx).into_iter().nth(index);
        let Some(picker) = &mut self.picker else {
            return false;
        };
        update(&mut picker.projects);
        if let Some(selected) = selected
            && let Some(index) = self
                .choices(cx)
                .iter()
                .position(|row| row.action == selected.action && row.args == selected.args)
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
                    let scans = if matches!(
                        picker.kind,
                        Sheet::Sessions | Sheet::SessionMenu | Sheet::Navigate
                    ) {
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

    pub(super) fn append_projects(&self, picker: &Picker, choices: &mut Vec<Choice>) {
        let mut hosts = self.project_hosts().peekable();
        if hosts.peek().is_none() {
            return;
        }
        choices.push(projects_choice(
            "Manage Projects…",
            "project.manage",
            Value::Null,
        ));
        for host in hosts {
            let projects = picker
                .projects
                .catalog
                .as_ref()
                .and_then(|c| c.host(&host.identity.canonical_key));
            let pinned = projects.into_iter().flat_map(|projects| &projects.pins);
            let discovered = picker
                .projects
                .discovered
                .get(&host.identity.canonical_key)
                .into_iter()
                .flatten();
            for (dir, pinned) in pinned.map(|dir| (dir, true)).chain(
                discovered
                    .filter(|dir| projects.is_none_or(|p| !p.pins.contains(*dir)))
                    .map(|dir| (dir, false)),
            ) {
                let name = projects::basename(dir);
                choices.push(projects_choice(
                    format!("Project · {name} · {} · {dir}", host.identity.name),
                    "project.open",
                    json!({"host":host.identity.id.0,"dir":dir,"label":name,"context":format!("{} · {dir}", host.identity.name),"pinned":pinned}),
                ));
            }
        }
    }

    pub(super) fn project_settings_rows(&self, picker: &Picker) -> Vec<Choice> {
        let mut choices = vec![projects_choice(
            "Back to Sessions",
            "project.back",
            Value::Null,
        )];
        let Some(catalog) = &picker.projects.catalog else {
            return choices;
        };
        for host in self.project_hosts() {
            for (setting, action) in [
                (Setting::Root, "project.add_root"),
                (Setting::Pin, "project.pin"),
            ] {
                choices.push(projects_choice(
                    format!("{} · {}", setting.add_label(), host.identity.name),
                    action,
                    json!({"host":host.identity.id.0}),
                ));
            }
            if let Some(projects) = catalog.host(&host.identity.canonical_key) {
                for (paths, label, action) in [
                    (&projects.roots, "Remove Root", "project.remove_root"),
                    (&projects.pins, "Unpin Folder", "project.unpin"),
                ] {
                    for dir in paths {
                        choices.push(projects_choice(
                            format!("{label} · {dir} · {}", host.identity.name),
                            action,
                            json!({"host":host.identity.id.0,"dir":dir}),
                        ));
                    }
                }
            }
        }
        choices
    }

    pub(super) fn choose_project_row(
        &mut self,
        row: &Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match row.action.as_str() {
            "project.manage" => self.open_sheet(Sheet::Projects, String::new(), window, cx),
            "project.back" => self.open_sheet(Sheet::Sessions, String::new(), window, cx),
            action if action.starts_with("project.") => {
                let Some(host) = row.args["host"].as_u64().map(HostId) else {
                    return true;
                };
                match action {
                    "project.add_root" | "project.pin" => {
                        let setting = if action == "project.add_root" {
                            Setting::Root
                        } else {
                            Setting::Pin
                        };
                        self.open_sheet(
                            Sheet::ProjectPath(host, setting),
                            String::new(),
                            window,
                            cx,
                        );
                    }
                    "project.remove_root" | "project.unpin" => {
                        let setting = if action == "project.remove_root" {
                            Setting::Root
                        } else {
                            Setting::Pin
                        };
                        if let Some(dir) = row.args["dir"].as_str() {
                            self.edit_project(host, setting, dir.into(), false, window, cx);
                        }
                    }
                    "project.open" => {
                        if let Some(dir) = row.args["dir"].as_str() {
                            self.open_project(host, dir.to_owned(), window, cx);
                        }
                    }
                    _ => (),
                }
            }
            _ => return false,
        }
        true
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
        let Some(picker) = self.picker.as_mut().filter(|picker| !picker.projects.busy) else {
            return;
        };
        let Some(host) = host else {
            picker.key_error = Some("That Rex host disconnected".into());
            cx.notify();
            return;
        };
        let id = picker.id;
        picker.projects.busy = true;
        picker.key_error = None;
        cx.notify();
        let task = cx.background_spawn(async move { task(host) });
        cx.spawn_in(window, async move |view, cx| {
            let result = task.await;
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(picker) = ui.picker.as_mut().filter(|picker| picker.id == id) else {
                    return;
                };
                picker.projects.busy = false;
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

    pub(super) fn edit_project(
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
                ui.open_sheet(Sheet::Projects, String::new(), window, cx);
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

    pub(super) fn project_row(row: &Choice, c: Chrome) -> gpui::AnyElement {
        let name = row.args["label"].as_str().unwrap_or("Project").to_owned();
        let detail = row.args["context"].as_str().unwrap_or_default().to_owned();
        let pinned = row.args["pinned"].as_bool() == Some(true);
        div()
            .flex()
            .flex_col()
            .justify_center()
            .flex_1()
            .min_w_0()
            .child(div().truncate().child(name))
            .child(
                div()
                    .truncate()
                    .text_size(px(11.))
                    .text_color(rgb(c.muted))
                    .child(if pinned {
                        format!("Pinned · {detail}")
                    } else {
                        detail
                    }),
            )
            .into_any_element()
    }

    pub(super) fn projects_notice(&self, picker: &Picker) -> Option<String> {
        let catalog = picker.projects.catalog.as_ref()?;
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

    pub(super) fn projects_busy(picker: &Picker) -> bool {
        picker.projects.busy
    }
}
