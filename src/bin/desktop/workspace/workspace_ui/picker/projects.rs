//! Project switcher entries, settings and path entry.
use super::HostId;
use crate::workspace::projects::{self, Catalog, Setting};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Host<'a> {
    pub(super) id: HostId,
    pub(super) key: &'a str,
    pub(super) name: &'a str,
}

#[derive(Default, PartialEq)]
pub(in crate::workspace::workspace_ui) struct ProjectList {
    pub(super) catalog: Option<Catalog>,
    pub(super) discovered: BTreeMap<String, BTreeSet<String>>,
    pub(super) busy: bool,
}

#[derive(Clone, PartialEq)]
pub(super) enum ProjectRow {
    Manage,
    Open {
        host: HostId,
        dir: String,
        context: String,
        pinned: bool,
    },
}

impl ProjectList {
    pub(super) fn rows<'a>(
        &self,
        hosts: impl Iterator<Item = Host<'a>>,
        query: &str,
    ) -> Vec<ProjectRow> {
        let mut hosts = hosts.peekable();
        if hosts.peek().is_none() {
            return Vec::new();
        }
        let mut rows = Vec::new();
        let query = query.to_lowercase();
        if matches_query("Manage Projects…", &query) {
            rows.push(ProjectRow::Manage);
        }
        for host in hosts {
            let projects = self
                .catalog
                .as_ref()
                .and_then(|catalog| catalog.host(host.key));
            let pinned = projects.into_iter().flat_map(|projects| &projects.pins);
            let discovered = self
                .discovered
                .get(host.key)
                .into_iter()
                .flatten()
                .filter(|dir| projects.is_none_or(|p| !p.pins.contains(*dir)));
            for (dir, pinned) in pinned
                .map(|dir| (dir, true))
                .chain(discovered.map(|dir| (dir, false)))
            {
                let context = format!("{} · {dir}", host.name);
                if !query.is_empty()
                    && !matches_query(
                        &format!("Project · {} · {context}", projects::basename(dir)),
                        &query,
                    )
                {
                    continue;
                }
                rows.push(ProjectRow::Open {
                    host: host.id,
                    dir: dir.clone(),
                    context,
                    pinned,
                });
            }
        }
        rows
    }
}

fn matches_query(title: &str, query: &str) -> bool {
    let title = title.to_lowercase();
    query.split_whitespace().all(|term| title.contains(term))
}

#[derive(Default, PartialEq)]
pub(in crate::workspace::workspace_ui) struct ProjectDialog {
    pub(super) list: ProjectList,
    path: Option<(HostId, Setting)>,
}

#[derive(Clone, PartialEq)]
pub(super) enum Action {
    Back,
    EnterPath(HostId, Setting),
    Edit {
        host: HostId,
        setting: Setting,
        dir: String,
        add: bool,
    },
}

impl ProjectDialog {
    pub(super) fn path(host: HostId, setting: Setting) -> Self {
        Self {
            path: Some((host, setting)),
            ..Self::default()
        }
    }

    pub(super) fn hint(&self) -> &'static str {
        self.path
            .map_or("Manage Projects", |(_, setting)| setting.prompt())
    }

    pub(super) fn is_list(&self) -> bool {
        self.path.is_none()
    }

    pub(super) fn submit<'a>(
        &self,
        hosts: impl Iterator<Item = Host<'a>>,
        query: &str,
        chosen: usize,
    ) -> Option<Action> {
        if let Some((host, setting)) = self.path {
            return Some(Action::Edit {
                host,
                setting,
                dir: query.to_owned(),
                add: true,
            });
        }
        self.rows(hosts, query)
            .into_iter()
            .nth(chosen)
            .map(|(_, action)| action)
    }

    pub(super) fn rows<'a>(
        &self,
        hosts: impl Iterator<Item = Host<'a>>,
        query: &str,
    ) -> Vec<(String, Action)> {
        if !self.is_list() {
            return Vec::new();
        }
        let mut rows = vec![("Back to Sessions".into(), Action::Back)];
        if let Some(catalog) = &self.list.catalog {
            for host in hosts {
                for setting in [Setting::Root, Setting::Pin] {
                    rows.push((
                        format!("{} · {}", setting.add_label(), host.name),
                        Action::EnterPath(host.id, setting),
                    ));
                }
                if let Some(projects) = catalog.host(host.key) {
                    for (paths, label, setting) in [
                        (&projects.roots, "Remove Root", Setting::Root),
                        (&projects.pins, "Unpin Folder", Setting::Pin),
                    ] {
                        for dir in paths {
                            rows.push((
                                format!("{label} · {dir} · {}", host.name),
                                Action::Edit {
                                    host: host.id,
                                    setting,
                                    dir: dir.clone(),
                                    add: false,
                                },
                            ));
                        }
                    }
                }
            }
        }
        let query = query.to_lowercase();
        rows.retain(|(title, _)| matches_query(title, &query));
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, Host, HostId, ProjectDialog, ProjectList, ProjectRow, Setting};

    fn host() -> Host<'static> {
        Host {
            id: HostId(8),
            key: "ssh://build",
            name: "Build host",
        }
    }

    fn list() -> serde_json::Result<ProjectList> {
        Ok(ProjectList {
            catalog: Some(serde_json::from_str(
                r#"{"hosts":{"ssh://build":{"roots":["/work"],"pins":["/work/zeta repo"]}}}"#,
            )?),
            ..ProjectList::default()
        })
    }

    #[test]
    fn pinned_projects_precede_discovery_and_match_host_and_path_once() -> serde_json::Result<()> {
        let mut list = list()?;
        list.discovered.insert(
            host().key.into(),
            ["/work/alpha".into(), "/work/zeta repo".into()].into(),
        );
        assert!(list.rows(std::iter::empty(), "").is_empty());
        let rows = list.rows([host()].into_iter(), "");
        assert!(matches!(&rows[..], [
            ProjectRow::Manage,
            ProjectRow::Open {host: HostId(8), dir: first, pinned: true, ..},
            ProjectRow::Open {dir: second, pinned: false, ..}
        ] if first == "/work/zeta repo" && second == "/work/alpha"));
        let filtered = list.rows([host()].into_iter(), "REPO  build /work");
        assert!(filtered == rows[1..2]);
        Ok(())
    }

    #[test]
    fn settings_submit_uses_filtered_host_and_path_and_preserves_literal_input()
    -> serde_json::Result<()> {
        let mut dialog = ProjectDialog::default();
        let hosts = || [host()].into_iter();
        assert!(dialog.submit(hosts(), "pin", 0).is_none());
        assert!(matches!(dialog.submit(hosts(), "", 0), Some(Action::Back)));
        dialog.list = list()?;
        assert!(matches!(
            dialog.submit(hosts(), "BUILD root", 0),
            Some(Action::EnterPath(HostId(8), Setting::Root))
        ));
        assert!(
            matches!(dialog.submit(hosts(), "BUILD root", 1), Some(Action::Edit{host: HostId(8), setting: Setting::Root, add: false, dir}) if dir == "/work")
        );
        assert!(
            matches!(dialog.submit(hosts(), "repo unpin", 0), Some(Action::Edit{host: HostId(8), setting: Setting::Pin, add: false, dir}) if dir == "/work/zeta repo")
        );
        let path = ProjectDialog::path(host().id, Setting::Pin);
        let input = "/work/$literal and spaces ";
        assert!(path.rows(hosts(), "").is_empty());
        assert!(
            matches!(path.submit(hosts(), input, 0), Some(Action::Edit {host: HostId(8), setting: Setting::Pin, add: true, dir}) if dir == input)
        );
        Ok(())
    }
}
