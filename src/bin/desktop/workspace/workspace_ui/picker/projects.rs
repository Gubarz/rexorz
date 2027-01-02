//! Project switcher entries, settings and path entry.
use super::{
    HostId, cycle,
    navigation::{Row, Selection},
};
use crate::workspace::projects::{self, Catalog, Setting};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(super) struct Host<'a> {
    pub(super) id: HostId,
    pub(super) key: &'a str,
    pub(super) name: &'a str,
}

#[derive(Default, PartialEq)]
pub(in crate::workspace::workspace_ui) struct ProjectList {
    catalog: Option<Catalog>,
    discovered: BTreeMap<String, BTreeSet<String>>,
    loading: Option<Loading>,
    pending: Option<Uuid>,
    pub(super) error: Option<String>,
    pub(super) chosen: usize,
}

#[derive(PartialEq)]
enum Loading {
    Catalog(Uuid),
    Scanning(Uuid, usize),
}

pub(super) enum Discovery {
    Catalog(anyhow::Result<Catalog>, usize),
    Children(String, BTreeSet<String>),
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
    pub(super) fn start_load(&mut self) -> Uuid {
        let id = Uuid::new_v4();
        self.loading = Some(Loading::Catalog(id));
        self.error = None;
        id
    }

    pub(super) fn apply(&mut self, id: Uuid, update: Discovery) -> bool {
        match (&self.loading, update) {
            (Some(Loading::Catalog(current)), Discovery::Catalog(result, count))
                if id == *current =>
            {
                self.loading = None;
                match result {
                    Ok(catalog) => {
                        self.catalog = Some(catalog);
                        self.discovered.clear();
                        if count != 0 {
                            self.loading = Some(Loading::Scanning(id, count));
                        }
                    }
                    Err(error) => self.error = Some(format!("{error:#}")),
                }
            }
            (Some(Loading::Scanning(current, remaining)), Discovery::Children(host, children))
                if id == *current =>
            {
                self.discovered.insert(host, children);
                self.loading = (*remaining > 1).then_some(Loading::Scanning(id, remaining - 1));
            }
            _ => return false,
        }
        true
    }

    pub(super) fn has_roots(&self, host: &str) -> bool {
        self.catalog
            .as_ref()
            .and_then(|c| c.host(host))
            .is_some_and(|p| !p.roots.is_empty())
    }

    pub(super) fn filter_changed(&mut self) {
        self.chosen = 0;
        self.error = None;
    }

    pub(super) fn step(&mut self, count: usize, previous: bool) -> usize {
        self.chosen = cycle(self.chosen, count, previous).unwrap_or_default();
        self.chosen
    }

    pub(super) fn reconcile(&mut self, target: &Selection, rows: &[Row]) -> Option<usize> {
        let index = rows.iter().position(|row| &row.selection == target)?;
        if self.chosen == index {
            return None;
        }
        self.chosen = index;
        Some(index)
    }

    pub(super) fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn begin(&mut self) -> Option<Uuid> {
        if self.busy() {
            return None;
        }
        let id = Uuid::new_v4();
        self.pending = Some(id);
        self.error = None;
        Some(id)
    }

    pub(super) fn finish(
        &mut self,
        id: Uuid,
        result: anyhow::Result<Completion>,
    ) -> Option<Completion> {
        if self.pending != Some(id) {
            return None;
        }
        self.pending = None;
        match result {
            Ok(completion) => Some(completion),
            Err(error) => {
                self.error = Some(format!("{error:#}"));
                None
            }
        }
    }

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
    Manage,
    EnterPath(HostId, Setting),
    Run(HostId, Operation),
}

#[derive(Clone, PartialEq)]
pub(super) enum Operation {
    Open(String),
    Edit {
        setting: Setting,
        dir: String,
        add: bool,
    },
}

pub(super) enum Completion {
    Edited,
    Opened(String),
}

impl From<ProjectRow> for Action {
    fn from(row: ProjectRow) -> Self {
        match row {
            ProjectRow::Manage => Self::Manage,
            ProjectRow::Open { host, dir, .. } => Self::Run(host, Operation::Open(dir)),
        }
    }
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
    ) -> Option<Action> {
        if self.list.busy() {
            return None;
        }
        if let Some((host, setting)) = self.path {
            return Some(Action::Run(
                host,
                Operation::Edit {
                    setting,
                    dir: query.to_owned(),
                    add: true,
                },
            ));
        }
        self.rows(hosts, query)
            .into_iter()
            .nth(self.list.chosen)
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
                                Action::Run(
                                    host.id,
                                    Operation::Edit {
                                        setting,
                                        dir: dir.clone(),
                                        add: false,
                                    },
                                ),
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
    use super::{
        Action, Completion, Discovery, Host, HostId, Operation, ProjectDialog, ProjectList,
        ProjectRow, Setting,
    };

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
        assert!(dialog.submit(hosts(), "pin").is_none());
        assert!(matches!(dialog.submit(hosts(), ""), Some(Action::Back)));
        dialog.list = list()?;
        assert!(matches!(
            dialog.submit(hosts(), "BUILD root"),
            Some(Action::EnterPath(HostId(8), Setting::Root))
        ));
        dialog.list.step(2, false);
        assert!(
            matches!(dialog.submit(hosts(), "BUILD root"), Some(Action::Run(HostId(8), Operation::Edit{ setting: Setting::Root, add: false, dir})) if dir == "/work")
        );
        dialog.list.filter_changed();
        assert!(
            matches!(dialog.submit(hosts(), "repo unpin"), Some(Action::Run(HostId(8), Operation::Edit{ setting: Setting::Pin, add: false, dir})) if dir == "/work/zeta repo")
        );
        let path = ProjectDialog::path(host().id, Setting::Pin);
        let input = "/work/$literal and spaces ";
        assert!(path.rows(hosts(), "").is_empty());
        assert!(
            matches!(path.submit(hosts(), input), Some(Action::Run(HostId(8), Operation::Edit { setting: Setting::Pin, add: true, dir})) if dir == input)
        );
        Ok(())
    }

    #[test]
    fn stale_catalog_and_directory_replies_cannot_replace_a_new_load() {
        let mut projects = ProjectList::default();
        let old = projects.start_load();
        let current = projects.start_load();
        assert!(!projects.apply(old, Discovery::Catalog(Err(anyhow::anyhow!("old")), 0)));
        assert!(projects.error.is_none());
        assert!(projects.apply(current, Discovery::Catalog(Ok(Default::default()), 1)));
        let children = |dir: &str| Discovery::Children(host().key.into(), [dir.into()].into());
        assert!(!projects.apply(old, children("/old")));
        assert!(projects.apply(current, children("/new")));
        assert!(!projects.apply(current, children("/late")));
        assert!(
            matches!(projects.rows([host()].into_iter(), "new").as_slice(),
            [ProjectRow::Open { dir, .. }] if dir == "/new")
        );
        assert!(projects.loading.is_none());
    }

    #[test]
    fn repeated_submissions_and_stale_replies_leave_the_current_operation_alone() {
        let mut dialog = ProjectDialog::path(host().id, Setting::Root);
        let first = dialog.list.begin().unwrap();
        assert!(dialog.list.begin().is_none());
        assert!(dialog.submit([host()].into_iter(), "/work").is_none());
        assert!(
            dialog
                .list
                .finish(first, Err(anyhow::anyhow!("retry")))
                .is_none()
        );
        assert_eq!(dialog.list.error.as_deref(), Some("retry"));
        let second = dialog.list.begin().unwrap();
        assert!(dialog.list.error.is_none());
        assert!(dialog.list.finish(first, Ok(Completion::Edited)).is_none());
        assert!(dialog.list.busy());
        assert!(matches!(
            dialog.list.finish(second, Ok(Completion::Edited)),
            Some(Completion::Edited)
        ));
        assert!(!dialog.list.busy());
        assert!(dialog.list.finish(second, Ok(Completion::Edited)).is_none());
    }
}
