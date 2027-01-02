use super::{Chrome, HostConnection, HostId, Picker, Sheet, WorkspaceUi, choice_list, choice_row};
use gpui::{Context, ParentElement, StatefulInteractiveElement, Styled, Task, Window, div, rgb};
use rex_api::workspace::queries::{
    TargetCandidate, TargetCompletions, TargetKind, TargetResolution,
};
use rex_api::workspace::{LayoutAction, WorkspaceAction};
use std::collections::HashSet;
use std::time::Duration;

pub(in crate::workspace::workspace_ui) struct TargetDialog {
    host: HostId,
    session: Option<String>,
    rows: Vec<TargetRow>,
    request: Option<Task<()>>,
}

impl PartialEq for TargetDialog {
    fn eq(&self, other: &Self) -> bool {
        self.host == other.host && self.session == other.session
    }
}

struct TargetRow {
    title: String,
    query: String,
}

impl TargetDialog {
    pub(in crate::workspace::workspace_ui) fn new(connection: &HostConnection) -> Self {
        Self {
            host: connection.identity.id,
            session: Self::session(connection).map(str::to_owned),
            rows: Vec::new(),
            request: None,
        }
    }

    fn session(connection: &HostConnection) -> Option<&str> {
        Some(&connection.session.state.as_ref()?.view.as_ref()?.session_id)
    }

    pub(super) fn active(&self, connection: &HostConnection) -> bool {
        self.host == connection.identity.id && self.session.as_deref() == Self::session(connection)
    }

    pub(super) fn len(&self) -> usize {
        self.rows.len()
    }

    pub(super) fn submission(&self, chosen: usize, input: &str) -> Option<String> {
        let query = self
            .rows
            .get(chosen)
            .map_or(input.trim(), |r| r.query.as_str());
        (!query.is_empty()).then(|| query.to_owned())
    }

    pub(super) fn content(
        &self,
        picker: &Picker,
        c: Chrome,
        cx: &mut Context<WorkspaceUi>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut list = choice_list(&picker.scroll);
        if self.rows.is_empty() {
            let text = if self.request.is_some() {
                "Looking up targets…"
            } else {
                "No matches"
            };
            return list.child(div().p_2().text_color(rgb(c.muted)).child(text));
        }
        let id = picker.id;
        for (i, row) in self.rows.iter().enumerate() {
            let query = row.query.clone();
            list = list.child(
                choice_row(i, i == picker.chosen, c)
                    .child(div().flex_1().min_w_0().truncate().child(row.title.clone()))
                    .on_click(cx.listener(move |ui, _, window, cx| {
                        if let Some(Picker {
                            kind: Sheet::Targets(dialog),
                            ..
                        }) = ui.picker.as_ref().filter(|p| p.id == id)
                            && dialog.rows.get(i).is_some_and(|r| r.query == query)
                        {
                            ui.lookup_target(Some(query.clone()), window, cx);
                        }
                    })),
            );
        }
        list
    }
}

fn target_choice(target: &TargetCandidate) -> TargetRow {
    let kind = match target.kind {
        TargetKind::Session => "Session".to_owned(),
        TargetKind::Window(ordinal) => format!("Tab {ordinal}"),
        TargetKind::Block => "Pane".to_owned(),
    };
    let id = target.id.as_str();
    let short = id.get(id.len().saturating_sub(6)..).unwrap_or(id);
    let title = [kind.as_str(), &target.label, &target.location, short]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    TargetRow {
        title,
        query: target.id.clone(),
    }
}

fn completions(response: &TargetCompletions, query: &str) -> Vec<TargetRow> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let mut exact = 0;
    for entry in &response.completions {
        let row = target_choice(&entry.target);
        if entry
            .value
            .as_ref()
            .is_some_and(|v| v.eq_ignore_ascii_case(query))
        {
            exact += 1;
            rows.insert(0, row);
        } else {
            rows.push(row);
        }
    }
    rows.retain(|row| seen.insert(row.query.clone()));
    // Only the server knows whether a label, position or ID suffix wins a collision.
    if !query.is_empty()
        && (exact > 1
            || rows.is_empty()
            || query.len() >= 4 && query.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        rows.insert(
            0,
            TargetRow {
                title: format!("Look up “{query}”"),
                query: query.into(),
            },
        );
    }
    rows
}

enum TargetUpdate {
    Rows(Vec<TargetRow>, Option<String>),
    Navigate(LayoutAction),
}

fn resolution(result: TargetResolution) -> TargetUpdate {
    match result {
        TargetResolution::Resolved(action) => TargetUpdate::Navigate(action),
        TargetResolution::Ambiguous(candidates) => TargetUpdate::Rows(
            candidates.iter().map(target_choice).collect(),
            Some("Several targets match. Choose one by ID.".into()),
        ),
        TargetResolution::Unavailable => TargetUpdate::Rows(
            Vec::new(),
            Some("This target is unavailable or detached.".into()),
        ),
        TargetResolution::NotFound(reason) => TargetUpdate::Rows(
            Vec::new(),
            Some(reason.unwrap_or_else(|| "No matching target.".into())),
        ),
    }
}

impl WorkspaceUi {
    pub(super) fn lookup_target(
        &mut self,
        selection: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        let Sheet::Targets(dialog) = &mut picker.kind else {
            return;
        };
        if !dialog.active(&self.connection) {
            self.close_sheet(window, cx);
            return;
        }
        dialog.request = None;
        dialog.rows.clear();
        let Some(commands) = self.connection.session.commands.clone() else {
            picker.key_error = Some("Reconnect to the host to search for targets.".into());
            return;
        };
        let id = picker.id;
        let query = picker.field.text().trim().to_owned();
        picker.chosen = 0;
        picker.scroll.scroll_to_item(0);
        picker.key_error = None;
        dialog.request = Some(cx.spawn_in(window, async move |view, cx| {
            let update = if let Some(selected) = selection {
                commands.resolve_target(selected).await.map(resolution)
            } else {
                if !query.is_empty() {
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                }
                commands
                    .complete_target(query.clone())
                    .await
                    .map(|response| TargetUpdate::Rows(completions(&response, &query), None))
            }
            .unwrap_or_else(|error| TargetUpdate::Rows(Vec::new(), Some(error.to_string())));
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(picker) = ui.picker.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                let Sheet::Targets(dialog) = &mut picker.kind else {
                    return;
                };
                if !dialog.active(&ui.connection) {
                    ui.close_sheet(window, cx);
                    return;
                }
                dialog.request = None;
                match update {
                    TargetUpdate::Rows(rows, error) => {
                        dialog.rows = rows;
                        picker.key_error = error;
                        cx.notify();
                    }
                    TargetUpdate::Navigate(action) => {
                        ui.close_sheet(window, cx);
                        ui.send(WorkspaceAction::Layout(action), cx);
                    }
                }
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HostId, TargetCandidate, TargetCompletions, TargetDialog, TargetKind, completions,
    };
    use rex_api::workspace::queries::TargetCompletion;

    #[test]
    fn completions_collapse_aliases_and_leave_collisions_to_rex() {
        let tab = |value: &str| TargetCompletion {
            value: Some(value.into()),
            target: TargetCandidate {
                id: "window:abcdef".into(),
                label: "dev".into(),
                location: "local".into(),
                kind: TargetKind::Window(2),
            },
        };
        let response = TargetCompletions {
            completions: vec![
                tab("2"),
                tab("abcdef"),
                TargetCompletion {
                    value: Some("2".into()),
                    target: TargetCandidate {
                        id: "session:abcdef".into(),
                        label: "2".into(),
                        location: String::new(),
                        kind: TargetKind::Session,
                    },
                },
            ],
        };
        let rows = completions(&response, "2");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].query, "2");
        assert_eq!(rows[1].title, "Session · 2 · abcdef");
        assert_eq!(rows[2].title, "Tab 2 · dev · local · abcdef");
        assert_eq!(rows[2].query, "window:abcdef");
        assert_eq!(completions(&response, "abcdef")[0].query, "abcdef");
        let dialog = TargetDialog {
            host: HostId(1),
            session: None,
            rows,
            request: None,
        };
        assert_eq!(dialog.submission(2, "2").as_deref(), Some("window:abcdef"));
        assert_eq!(dialog.submission(3, "  other  ").as_deref(), Some("other"));
        assert_eq!(dialog.submission(3, "  "), None);
    }

    #[test]
    fn only_nonempty_queries_offer_lookup_when_no_rows_match() {
        let empty = TargetCompletions {
            completions: vec![],
        };
        assert!(completions(&empty, "").is_empty());
        assert_eq!(
            completions(&empty, "window:abcdef")[0].query,
            "window:abcdef"
        );
    }
}
