use super::super::WorkspaceUi;
use super::Choice;
use gpui::{Context, Window};
use rex_api::workspace::queries::{
    TargetCandidate, TargetCompletions, TargetKind, TargetResolution,
};
use rex_api::workspace::{LayoutAction, WorkspaceAction};
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

fn target_choice(target: &TargetCandidate) -> Choice {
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
    Choice {
        title,
        action: target.id.clone(),
        args: Value::Null,
    }
}

fn completions(response: &TargetCompletions, query: &str) -> Vec<Choice> {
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
    rows.retain(|row| seen.insert(row.action.clone()));
    // Only the server knows whether a label, position or ID suffix wins a collision.
    if !query.is_empty()
        && (exact > 1
            || rows.is_empty()
            || query.len() >= 4 && query.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        rows.insert(
            0,
            Choice {
                title: format!("Look up “{query}”"),
                action: query.into(),
                args: Value::Null,
            },
        );
    }
    rows
}

enum TargetUpdate {
    Rows(Vec<Choice>, Option<String>),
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
        let Some(commands) = self.connection.session.commands.clone() else {
            picker.key_error = Some("Reconnect to the host to search for targets.".into());
            return;
        };
        let host = self.connection.identity.id;
        let id = picker.id;
        let query = picker.field.text().trim().to_owned();
        picker.chosen = 0;
        picker.scroll.scroll_to_item(0);
        picker.target_rows.clear();
        picker.key_error = None;
        picker.target_request = Some(cx.spawn_in(window, async move |view, cx| {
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
                if ui.connection.identity.id != host {
                    ui.close_sheet(window, cx);
                    return;
                }
                picker.target_request = None;
                match update {
                    TargetUpdate::Rows(rows, error) => {
                        picker.target_rows = rows;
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
    use super::{TargetCandidate, TargetCompletions, TargetKind, completions};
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
        assert_eq!(rows[0].action, "2");
        assert_eq!(rows[1].title, "Session · 2 · abcdef");
        assert_eq!(rows[2].title, "Tab 2 · dev · local · abcdef");
        assert_eq!(rows[2].action, "window:abcdef");
        assert_eq!(completions(&response, "abcdef")[0].action, "abcdef");
    }

    #[test]
    fn only_nonempty_queries_offer_lookup_when_no_rows_match() {
        let empty = TargetCompletions {
            completions: vec![],
        };
        assert!(completions(&empty, "").is_empty());
        assert_eq!(
            completions(&empty, "window:abcdef")[0].action,
            "window:abcdef"
        );
    }
}
