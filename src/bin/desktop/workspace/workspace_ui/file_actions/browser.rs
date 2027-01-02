//! Terminal-host paths, directory requests and the rows they present.
use rex_api::files::Directory;
use rex_commands::files::FileOperation;
use std::path::Path;
use uuid::Uuid;

#[derive(Debug, PartialEq)]
pub(in crate::workspace::workspace_ui) enum Selection {
    Browse(String),
    Search { directory: String, prefix: String },
    Choose(String),
}

pub(in crate::workspace::workspace_ui) struct Row {
    pub(in crate::workspace::workspace_ui) title: String,
    pub(in crate::workspace::workspace_ui) selection: Selection,
}

pub(in crate::workspace::workspace_ui) struct Listing {
    pub(super) operation: FileOperation,
    current: String,
    directory: Option<Directory>,
    loading: Option<Uuid>,
}

impl Listing {
    pub(super) fn new(operation: FileOperation) -> Self {
        Self {
            operation,
            current: String::new(),
            directory: None,
            loading: None,
        }
    }

    pub(super) fn begin(&mut self, path: &str) -> Uuid {
        // A fresh request also distinguishes two pickers opened on the same path.
        let id = Uuid::new_v4();
        self.loading = Some(id);
        path.clone_into(&mut self.current);
        self.directory = None;
        id
    }

    pub(super) fn finish<E>(
        &mut self,
        id: Uuid,
        result: Result<Directory, E>,
    ) -> Option<Result<(), E>> {
        if self.loading != Some(id) {
            return None;
        }
        self.loading = None;
        Some(result.map(|directory| {
            self.current.clone_from(&directory.path);
            self.directory = Some(directory);
        }))
    }

    fn chooser_label(&self) -> &'static str {
        match self.operation {
            FileOperation::InsertPath => "Insert",
            FileOperation::ChangeDirectory => "Go to",
            FileOperation::Download => "Download",
        }
    }

    fn resolve(&self, path: &str) -> String {
        if path.starts_with(['/', '~']) {
            path.to_owned()
        } else {
            Path::new(&self.current)
                .join(path)
                .to_string_lossy()
                .into_owned()
        }
    }

    pub(super) fn rows(&self, query: &str, recent: &[String]) -> Vec<Row> {
        let filter = query.to_lowercase();
        let mut rows = Vec::new();
        let mut add = |title: String, selection: Selection| {
            if filter.is_empty() || title.to_lowercase().contains(&filter) {
                rows.push(Row { title, selection });
            }
        };
        if self.operation == FileOperation::InsertPath {
            for path in recent {
                add(
                    format!("Recent · {path}"),
                    Selection::Choose(self.resolve(path)),
                );
            }
        }
        if let Some(d) = &self.directory {
            if self.operation != FileOperation::Download {
                add(
                    format!("{} {}", self.chooser_label(), d.path),
                    Selection::Choose(d.path.clone()),
                );
            }
            if let Some(parent) = Path::new(&d.path).parent().and_then(Path::to_str) {
                add(format!("↑  {parent}"), Selection::Browse(parent.to_owned()));
            }
            if d.home != d.path {
                add(
                    format!("Home · {}", d.home),
                    Selection::Browse(d.home.clone()),
                );
            }
            for e in &d.entries {
                if e.directory {
                    add(format!("{}/", e.name), Selection::Browse(e.path.clone()));
                } else {
                    add(e.name.clone(), Selection::Choose(e.path.clone()));
                }
            }
            if d.truncated && !query.is_empty() {
                add(
                    format!("Search this folder for {query}"),
                    Selection::Search {
                        directory: d.path.clone(),
                        prefix: query.to_owned(),
                    },
                );
            }
        }
        if self.loading.is_none() && (query.contains('/') || query == "~") {
            let path = self.resolve(query);
            add(format!("Browse {query}"), Selection::Browse(path.clone()));
            add(
                format!("{} {query}", self.chooser_label()),
                Selection::Choose(path),
            );
        }
        rows
    }

    pub(in crate::workspace::workspace_ui) fn path_completion(
        &self,
        query: &str,
        row: &Row,
    ) -> Option<String> {
        if self.operation != FileOperation::InsertPath || self.loading.is_some() {
            return None;
        }
        let path = match &row.selection {
            Selection::Browse(path) | Selection::Choose(path) => path,
            Selection::Search { .. } => return None,
        };
        completion_suffix(query, &row.title, path).map(str::to_owned)
    }
}

fn completion_suffix<'a>(query: &str, title: &'a str, path: &str) -> Option<&'a str> {
    if query.is_empty() || Path::new(path).file_name()? != title.trim_end_matches('/') {
        return None;
    }
    title
        .strip_prefix(query)
        .filter(|suffix| !suffix.is_empty())
}

#[test]
fn path_completion_only_suggests_the_remaining_entry_name() {
    let name = "test space 界日.txt";
    let path = "/tmp/test space 界日.txt";
    assert_eq!(
        completion_suffix("test space 界", name, path),
        Some("日.txt")
    );
    assert_eq!(
        completion_suffix("test ", name, path),
        Some("space 界日.txt")
    );
    assert_eq!(
        completion_suffix("dir", "directory/", "/tmp/directory"),
        Some("ectory/")
    );
    for query in ["", "space", name] {
        assert_eq!(completion_suffix(query, name, path), None);
    }
    assert_eq!(completion_suffix("Ins", "Insert /tmp", "/tmp"), None);
}

#[cfg(test)]
mod tests {
    use super::{Listing, Selection};
    use rex_api::files::{Directory, Entry};
    use rex_commands::files::FileOperation;
    use std::path::Path;

    fn directory() -> Directory {
        Directory {
            path: "/work/src".into(),
            home: "/home/me".into(),
            entries: [("Docs", true), ("Abc界.txt", false)]
                .into_iter()
                .map(|(name, directory)| Entry {
                    name: name.into(),
                    path: format!("/work/src/{name}"),
                    directory,
                    symlink: false,
                })
                .collect(),
            truncated: true,
        }
    }

    fn loaded(operation: FileOperation) -> Listing {
        let mut listing = Listing::new(operation);
        let id = listing.begin(".");
        assert_eq!(listing.finish(id, Ok::<_, ()>(directory())), Some(Ok(())));
        listing
    }

    #[test]
    fn insert_rows_keep_order_filter_and_complete_without_reparsing_titles() {
        let listing = loaded(FileOperation::InsertPath);
        let rows = listing.rows("", &["/recent".into()]);
        assert_eq!(
            rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
            [
                "Recent · /recent",
                "Insert /work/src",
                "↑  /work",
                "Home · /home/me",
                "Docs/",
                "Abc界.txt"
            ]
        );
        assert_eq!(
            rows[4].selection,
            Selection::Browse("/work/src/Docs".into())
        );
        assert_eq!(
            rows[5].selection,
            Selection::Choose("/work/src/Abc界.txt".into())
        );
        assert_eq!(
            listing.path_completion("Abc界", &rows[5]).as_deref(),
            Some(".txt")
        );
        let filtered = listing.rows("aBC", &[]);
        assert_eq!(filtered.len(), 2);
        assert_eq!(filtered[0].selection, rows[5].selection);
        assert_eq!(
            filtered[1].selection,
            Selection::Search {
                directory: "/work/src".into(),
                prefix: "aBC".into(),
            }
        );
    }

    #[test]
    fn downloads_cannot_choose_the_current_directory_and_never_show_recents() {
        let listing = loaded(FileOperation::Download);
        let rows = listing.rows("", &["/recent".into()]);
        assert_eq!(
            rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
            ["↑  /work", "Home · /home/me", "Docs/", "Abc界.txt"]
        );
        assert_eq!(listing.path_completion("Abc", &rows[3]), None);
    }

    #[test]
    fn typed_paths_resolve_against_the_returned_directory_and_preserve_tilde() {
        let listing = loaded(FileOperation::ChangeDirectory);
        for path in ["sub/dir", "~", "~/dir", "/root"] {
            let expected = if path == "sub/dir" {
                Path::new("/work/src")
                    .join(path)
                    .to_string_lossy()
                    .into_owned()
            } else {
                path.into()
            };
            let rows = listing.rows(path, &[]);
            assert_eq!(
                rows[rows.len() - 2].selection,
                Selection::Browse(expected.clone())
            );
            assert_eq!(rows[rows.len() - 1].selection, Selection::Choose(expected));
        }
    }

    #[test]
    fn only_the_latest_request_for_this_listing_can_complete_once() {
        let other = Listing::new(FileOperation::InsertPath).begin(".");
        let mut listing = Listing::new(FileOperation::InsertPath);
        let old = listing.begin(".");
        let current = listing.begin(".");
        assert_eq!(listing.finish(other, Ok::<_, ()>(directory())), None);
        assert_eq!(listing.finish(old, Err("obsolete")), None);
        assert!(listing.rows("~/dir", &[]).is_empty());
        assert_eq!(listing.finish(current, Err("denied")), Some(Err("denied")));
        assert_eq!(listing.finish(current, Ok::<_, ()>(directory())), None);
        assert_eq!(listing.rows("~/dir", &[]).len(), 2);
    }
}
