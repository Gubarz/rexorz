use rex_api::workspace::{
    LayoutAction,
    queries::{
        BlockMenu, BlockShortcuts, ServerDiagnostics, TargetCandidate, TargetCompletions,
        TargetKind, TargetResolution,
    },
};
use serde_json::{from_value, json};

#[test]
fn null_actions_clear_shortcuts_but_missing_or_invalid_lists_are_errors() -> serde_json::Result<()>
{
    assert!(from_value::<BlockShortcuts>(json!({})).is_err());
    assert!(from_value::<BlockShortcuts>(json!({"actions": {}})).is_err());
    let shortcuts: BlockShortcuts = from_value(json!({"actions": null}))?;
    assert!(shortcuts.actions.is_empty());
    Ok(())
}

#[test]
fn shortcuts_keep_valid_siblings_and_prefer_local_action_names() -> serde_json::Result<()> {
    let shortcuts: BlockShortcuts = from_value(json!({"actions": [
        {"method": "open", "future_field": true},
        {"action": "broken", "checked": "yes"},
        {"action": "toggle", "method": "fallback", "disabled_reason": ""},
        {"action": "other.creator.rename", "method": "rename"},
        {"method": ""}
    ]}))?;
    let names: Vec<_> = shortcuts.actions.iter().map(|entry| entry.name()).collect();
    assert_eq!(names, [Some("open"), Some("toggle"), None, None]);
    assert_eq!(shortcuts.actions[1].disabled_reason, None);
    Ok(())
}

#[test]
fn nested_menu_entries_require_actions_and_preserve_custom_arguments() -> serde_json::Result<()> {
    assert!(from_value::<BlockMenu>(json!({}))?.items.is_empty());
    let args = json!({"paths": ["a", "b"], "options": {"preview": false}});
    let menu: BlockMenu = from_value(json!({"items": [{"title": "Files", "items": [
        {"method": "open"},
        {"action": "other.creator.open"},
        {"action": "open", "args": args, "future_field": 1}
    ]}]}))?;
    let children = menu.items[0].items.as_deref().expect("submenu");
    assert_eq!(children[0].name(), None);
    assert_eq!(children[1].name(), None);
    assert_eq!(children[2].name(), Some("open"));
    assert_eq!(children[2].state.args, args);
    Ok(())
}

#[test]
fn partial_diagnostics_distinguish_missing_metrics_from_zero() -> serde_json::Result<()> {
    let snapshot: ServerDiagnostics = from_value(json!({
        "process": {"rss_bytes": 4096},
        "queues": {"data_backlog_bytes": 0},
        "future_section": {}
    }))?;
    assert_eq!(snapshot.process.rss_bytes, Some(4096));
    assert_eq!(snapshot.process.memory_bytes, None);
    assert_eq!(snapshot.counts.sessions, None);
    assert_eq!(snapshot.queues.data_backlog_bytes, Some(0));
    Ok(())
}

#[test]
fn resolved_panes_need_a_window_and_resolved_tabs_need_no_ordinal() -> serde_json::Result<()> {
    let resolve = |target: &serde_json::Value| {
        from_value::<TargetResolution>(json!({
            "results": [{"status": "resolved", "target": target}]
        }))
    };
    let session = json!({"kind":"session","session_id":"s"});
    let tab = json!({"kind":"window","session_id":"s","window_id":"w"});
    let mut pane = json!({"kind":"block","session_id":"s","block_id":"p"});
    assert_eq!(resolve(&pane)?, TargetResolution::Unavailable);
    pane["window_id"] = json!("w");
    for (target, window, block) in [
        (session, None, None),
        (tab, Some("w"), None),
        (pane, Some("w"), Some("p")),
    ] {
        assert_eq!(
            resolve(&target)?,
            TargetResolution::Resolved(LayoutAction::Navigate {
                session: "s".into(),
                window: window.map(String::from),
                block: block.map(String::from),
            })
        );
    }
    Ok(())
}

#[test]
fn a_missing_or_invalid_first_result_never_redirects_to_another_target() -> serde_json::Result<()> {
    let other = json!({"status":"resolved","target":{"kind":"session","session_id":"other"}});
    for reply in [json!({}), json!({"results":[null, other]})] {
        assert_eq!(
            from_value::<TargetResolution>(reply)?,
            TargetResolution::NotFound(None)
        );
    }
    assert!(from_value::<TargetResolution>(json!({"results":[{"status":42}]})).is_err());
    let reply = json!({"results":[{"status":"future","reason":"Not visible"}]});
    assert_eq!(
        from_value::<TargetResolution>(reply)?,
        TargetResolution::NotFound(Some("Not visible".into()))
    );
    Ok(())
}

#[test]
fn completions_and_ambiguous_results_keep_the_same_valid_candidates() -> serde_json::Result<()> {
    let tab = json!({"kind":"window","session_id":"s","window_id":"w","ordinal":2,
                     "label":"Editor","where":"work"});
    let detached = json!({"kind":"block","block_id":"p"});
    let reply: TargetCompletions = from_value(json!({"completions":[
        {"target":detached}, {"value":"edit","target":tab}, {"target":false}
    ]}))?;
    assert_eq!(reply.completions.len(), 1);
    let candidate = TargetCandidate {
        kind: TargetKind::Window(2),
        id: "w".into(),
        label: "Editor".into(),
        location: "work".into(),
    };
    assert_eq!(reply.completions[0].value.as_deref(), Some("edit"));
    assert_eq!(reply.completions[0].target, candidate);
    let result = json!({"status":"ambiguous","candidates":[detached, tab]});
    assert_eq!(
        from_value::<TargetResolution>(json!({"results":[result]}))?,
        TargetResolution::Ambiguous(vec![candidate])
    );
    Ok(())
}
