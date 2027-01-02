//! Navigation state, typed switcher targets and section ordering.
use super::{HostId, ProjectList, activity, cycle, projects::ProjectRow};
use gpui::{Context, Task, WindowId};
use rex_commands::Builtin;
use std::{rc::Rc, time::Duration};

#[derive(PartialEq)]
pub(super) enum Scope {
    Browse {
        projects: ProjectList,
        filter: Filter,
    },
    Session(String),
}

pub(in crate::workspace::workspace_ui) struct Navigator {
    pub(super) scope: Scope,
    _clock: Task<()>,
}

impl PartialEq for Navigator {
    fn eq(&self, other: &Self) -> bool {
        self.scope == other.scope
    }
}

impl Navigator {
    pub(super) fn new<V: 'static>(scope: Scope, cx: &Context<V>) -> Self {
        let clock = cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            scope,
            _clock: clock,
        }
    }

    pub(super) fn filter(&self) -> Option<Filter> {
        match self.scope {
            Scope::Browse { filter, .. } => Some(filter),
            Scope::Session(_) => None,
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum Filter {
    #[default]
    All,
    Sessions,
    Panes,
    Activity,
}

impl Filter {
    pub(super) const OPTIONS: [(Self, &'static str); 4] = [
        (Self::All, "All"),
        (Self::Sessions, "Sessions"),
        (Self::Panes, "Tabs & Panes"),
        (Self::Activity, "Activity"),
    ];

    pub(super) fn includes(self, section: Section) -> bool {
        match self {
            Self::All => true,
            Self::Sessions => matches!(section, Section::Sessions | Section::Projects),
            Self::Panes => section == Section::Panes,
            Self::Activity => section >= Section::Blocked,
        }
    }

    pub(super) fn next(self, reverse: bool) -> Self {
        let index = Self::OPTIONS.iter().position(|(filter, _)| *filter == self);
        Self::OPTIONS
            [cycle(index.unwrap_or_default(), Self::OPTIONS.len(), reverse).unwrap_or_default()]
        .0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Section {
    Sessions,
    Tabs,
    Panes,
    Projects,
    Work,
    Commands,
    Settings,
    Blocked,
    Error,
    Working,
    Done,
    OtherActivity,
}

impl Section {
    pub(super) fn process(status: &str) -> Self {
        match status {
            "blocked" => Self::Blocked,
            "error" => Self::Error,
            "working" => Self::Working,
            "done" => Self::Done,
            _ => Self::OtherActivity,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Destination {
    Here,
    Attached(HostId),
    Window(WindowId, HostId),
}

#[derive(Clone, PartialEq)]
pub(super) enum Selection {
    Builtin(Builtin),
    Session {
        host: Option<HostId>,
        id: String,
    },
    NewOnHost(HostId),
    Expand(String),
    Navigate {
        destination: Destination,
        session: String,
        tab: Option<String>,
        block: Option<String>,
        process: Option<String>,
    },
    Tab(activity::Target),
    Project(ProjectRow),
}

pub(super) struct Heading {
    pub(super) id: HostId,
    pub(super) name: String,
    pub(super) local: bool,
    pub(super) can_create: bool,
}

pub(super) struct Row {
    pub(super) section: Section,
    pub(super) title: String,
    pub(super) detail: Option<String>,
    pub(super) status: Option<String>,
    pub(super) badge: Option<String>,
    pub(super) heading: Option<Rc<Heading>>,
    pub(super) current: bool,
    pub(super) selection: Selection,
}

impl Row {
    pub(super) fn new(section: Section, title: String, selection: Selection) -> Self {
        Self {
            section,
            title,
            selection,
            detail: None,
            status: None,
            badge: None,
            heading: None,
            current: false,
        }
    }

    pub(super) fn matches(&self, query: &str, search: &mut String) -> bool {
        let kind = match &self.selection {
            Selection::Expand(_) => Some("Session"),
            Selection::Navigate {
                process: Some(_), ..
            } => Some("Process"),
            Selection::Navigate { tab, block, .. } => Some(if block.is_some() {
                "Pane"
            } else if tab.is_some() {
                "Tab"
            } else {
                "Session"
            }),
            _ => None,
        };
        search.clear();
        for field in [
            kind,
            Some(self.title.as_str()),
            self.status.as_deref(),
            self.detail.as_deref(),
            self.heading.as_ref().map(|host| host.name.as_str()),
        ]
        .into_iter()
        .flatten()
        {
            if !search.is_empty() {
                search.push_str(" · ");
            }
            search.extend(field.chars().flat_map(char::to_lowercase));
        }
        query.split_whitespace().all(|term| search.contains(term))
    }

    pub(super) fn merge(mut rows: Vec<Self>, projects: Vec<ProjectRow>) -> Vec<Self> {
        rows.sort_by_key(|row| row.section);
        if !projects.is_empty() {
            let index = rows.partition_point(|row| row.section < Section::Projects);
            rows.splice(
                index..index,
                projects.into_iter().map(|project| {
                    let (title, detail) = match &project {
                        ProjectRow::Manage => ("Manage Projects…".to_owned(), None),
                        ProjectRow::Open {
                            dir,
                            context,
                            pinned,
                            ..
                        } => (
                            crate::workspace::projects::basename(dir).to_owned(),
                            Some(if *pinned {
                                format!("Pinned · {context}")
                            } else {
                                context.clone()
                            }),
                        ),
                    };
                    let mut row = Self::new(Section::Projects, title, Selection::Project(project));
                    row.detail = detail;
                    row
                }),
            );
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::{Destination, Filter, HostId, ProjectList, ProjectRow, Row, Section, Selection};
    use rex_commands::Builtin;

    fn tab(destination: Destination) -> Row {
        Row::new(
            Section::Panes,
            "Build".into(),
            Selection::Navigate {
                destination,
                session: "same-session".into(),
                tab: Some("same-tab".into()),
                block: None,
                process: None,
            },
        )
    }

    #[test]
    fn duplicate_tab_ids_are_distinguished_by_attached_host_and_window() {
        let target = tab(Destination::Attached(HostId(2))).selection;
        let rows = Row::merge(
            vec![
                tab(Destination::Here),
                tab(Destination::Attached(HostId(1))),
                tab(Destination::Attached(HostId(2))),
                tab(Destination::Window(2_u64.into(), HostId(1))),
                tab(Destination::Window(2_u64.into(), HostId(2))),
                tab(Destination::Window(3_u64.into(), HostId(2))),
            ],
            vec![ProjectRow::Manage],
        );
        assert_eq!(rows.iter().position(|row| row.selection == target), Some(2));
        assert!(rows[2].selection != rows[4].selection);
        let target = tab(Destination::Window(2_u64.into(), HostId(2))).selection;
        assert_eq!(rows.iter().position(|row| row.selection == target), Some(4));
        assert!(rows[4].selection != rows[5].selection);
    }

    #[test]
    fn discovery_preserves_selection_after_projects_and_before_activity() {
        let choices = || {
            vec![
                Row::new(
                    Section::Working,
                    "Build".into(),
                    Selection::Navigate {
                        destination: Destination::Here,
                        session: "s".into(),
                        tab: Some("w".into()),
                        block: Some("b".into()),
                        process: Some("run".into()),
                    },
                ),
                Row::new(
                    Section::Commands,
                    "New Session".into(),
                    Selection::Builtin(Builtin::SessionNew),
                ),
                tab(Destination::Here),
                Row::new(
                    Section::Sessions,
                    "Session".into(),
                    Selection::Expand("s".into()),
                ),
            ]
        };
        let before = Row::merge(choices(), vec![ProjectRow::Manage]);
        let after = Row::merge(
            choices(),
            vec![
                ProjectRow::Manage,
                ProjectRow::Open {
                    host: HostId(1),
                    dir: "/work".into(),
                    context: "local · /work".into(),
                    pinned: true,
                },
            ],
        );
        assert!(after.iter().map(|row| row.section).eq([
            Section::Sessions,
            Section::Panes,
            Section::Projects,
            Section::Projects,
            Section::Commands,
            Section::Working
        ]));
        let mut projects = ProjectList::default();
        assert_eq!(projects.step(before.len(), true), 4);
        assert_eq!(projects.step(before.len(), true), 3);
        let selected = &before[projects.chosen].selection;
        assert!(matches!(selected, Selection::Builtin(Builtin::SessionNew)));
        assert_eq!(projects.reconcile(selected, &after), Some(4));
        assert!(after[projects.chosen].selection == *selected);
        assert_eq!(after[3].detail.as_deref(), Some("Pinned · local · /work"));
    }

    #[test]
    fn search_uses_navigation_kind_and_context_and_filters_cycle_both_ways() {
        let mut row = tab(Destination::Here);
        row.detail = Some("Amber · Local".into());
        let mut search = String::new();
        assert!(row.matches("local   tab amb build", &mut search));
        assert!(!row.matches("pane build", &mut search));
        assert!(Filter::Sessions.includes(Section::Projects));
        assert!(!Filter::Activity.includes(Section::Projects));
        assert!(Filter::All.next(true) == Filter::Activity);
        assert!(Filter::Activity.next(false) == Filter::All);
    }
}
