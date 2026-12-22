use super::*;
use rex_api::workspace::LayoutAction;

fn target_choice(target: &Value) -> Option<Choice> {
    let (kind, id) = match target["kind"].as_str()? {
        "session" => ("Session".to_owned(), target["session_id"].as_str()?),
        "window" => (
            format!("Tab {}", target["ordinal"].as_u64()?),
            target["window_id"].as_str()?,
        ),
        "block" if target["window_id"].is_string() => {
            ("Pane".to_owned(), target["block_id"].as_str()?)
        }
        _ => return None,
    };
    let short = id.get(id.len().saturating_sub(6)..).unwrap_or(id);
    let title = [
        kind.as_str(),
        target["label"].as_str().unwrap_or_default(),
        target["where"].as_str().unwrap_or_default(),
        short,
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" · ");
    Some(Choice {
        title,
        action: id.into(),
        args: Value::Null,
    })
}

fn completions(response: &Value, query: &str) -> Vec<Choice> {
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    let mut exact = 0;
    for entry in response["completions"].as_array().into_iter().flatten() {
        let Some(row) = target_choice(&entry["target"]) else {
            continue;
        };
        if entry["value"]
            .as_str()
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

fn navigation(target: &Value) -> Option<LayoutAction> {
    let (window, block) = match target["kind"].as_str()? {
        "session" => (None, None),
        "window" => (Some(target["window_id"].as_str()?.to_owned()), None),
        "block" => (
            Some(target["window_id"].as_str()?.to_owned()),
            Some(target["block_id"].as_str()?.to_owned()),
        ),
        _ => return None,
    };
    Some(LayoutAction::Navigate {
        session: target["session_id"].as_str()?.to_owned(),
        window,
        block,
    })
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
        let resolve = selection.is_some();
        let query = selection.unwrap_or_else(|| picker.query.trim().to_owned());
        picker.chosen = 0;
        picker.scroll.scroll_to_item(0);
        picker.target_rows.clear();
        picker.key_error = None;
        picker.target_request = Some(cx.spawn_in(window, async move |view, cx| {
            if !resolve && !query.is_empty() {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            let reply = commands.lookup_target(query.clone(), resolve).await;
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(picker) = ui.picker.as_mut().filter(|p| p.id == id) else {
                    return;
                };
                if ui.connection.identity.id != host {
                    ui.close_sheet(window, cx);
                    return;
                }
                picker.target_request = None;
                match reply {
                    Err(error) => picker.key_error = Some(error.to_string()),
                    Ok(response) if !resolve => picker.target_rows = completions(&response, &query),
                    Ok(response) => {
                        let result = &response["results"][0];
                        match result["status"].as_str() {
                            Some("resolved") => {
                                if let Some(action) = navigation(&result["target"]) {
                                    ui.close_sheet(window, cx);
                                    ui.send(WorkspaceAction::Layout(action), cx);
                                    return;
                                }
                                picker.key_error =
                                    Some("This target is unavailable or detached.".into());
                            }
                            Some("ambiguous") => {
                                picker.target_rows = result["candidates"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(target_choice)
                                    .collect();
                                picker.key_error =
                                    Some("Several targets match. Choose one by ID.".into());
                            }
                            _ => {
                                picker.key_error = Some(
                                    result["reason"]
                                        .as_str()
                                        .filter(|r| !r.is_empty())
                                        .unwrap_or("No matching target.")
                                        .into(),
                                )
                            }
                        }
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completions_collapse_aliases_and_leave_collisions_to_rex() {
        let tab = json!({"kind":"window","session_id":"s","window_id":"window:abcdef","ordinal":2,"label":"dev"});
        let response = json!({"completions":[
            {"value":"2","target":tab},
            {"value":"abcdef","target":tab},
            {"value":"2","target":{"kind":"session","session_id":"session:abcdef","label":"2"}},
            {"value":"shell","target":{"kind":"block","block_id":"block:detached"}},
            {"value":"extra","target":{"kind":"other"}}
        ]});
        let rows = completions(&response, "2");
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].action, "2");
        assert!(
            rows.iter()
                .any(|r| r.action == "window:abcdef" && r.title.contains("Tab 2"))
        );
        assert_eq!(
            completions(&json!({}), "window:abcdef")[0].action,
            "window:abcdef"
        );
    }

    #[test]
    fn a_missing_window_never_redirects_a_pane_to_the_active_tab() {
        let mut pane = json!({"kind":"block","session_id":"s","block_id":"p"});
        assert_eq!(navigation(&pane), None);
        pane["window_id"] = json!("w");
        assert_eq!(
            navigation(&pane),
            Some(LayoutAction::Navigate {
                session: "s".into(),
                window: Some("w".into()),
                block: Some("p".into())
            })
        );
        assert_eq!(
            navigation(&json!({"kind":"session","session_id":"s"})),
            Some(LayoutAction::Navigate {
                session: "s".into(),
                window: None,
                block: None
            })
        );
    }
}
