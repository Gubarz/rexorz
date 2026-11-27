mod common;

use anyhow::{Context, Result};
use common::Server;
use rex_client::workspace::Workspace;
use serde_json::Value;
use std::time::Duration;

#[tokio::test]
async fn observes_status_and_native_notifications_from_another_session_without_focus_or_ownership()
-> Result<()> {
    let server = Server::start()?;
    let create = || -> Result<String> {
        let data: Value = serde_json::from_str(&server.rex(&["new", "--json"])?)?;
        Ok(data["session_id"]
            .as_str()
            .context("missing session")?
            .into())
    };
    let first = create()?;
    let second = create()?;
    let mut app = Workspace::open(&server.socket, Some(&first)).await?;
    let other = app
        .state()
        .session_view(&second)
        .context("other session missing")?;
    let block = other.windows[0]
        .focused_block_id
        .clone()
        .context("other pane missing")?;
    server.rex(&["send","-s",&second,"-b",&block,"printf '\\033]7501;state=blocked:msg=UmV2aWV3\\007\\033]777;notify;Build;Review\\007\\033]9;Second notice\\007'; sleep 1\n"])?;
    let mut notifications = std::collections::HashSet::new();
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            for event in app.take_notifications() {
                assert_eq!((&event.session, &event.block), (&second, &block));
                notifications.insert((event.title.clone(), event.body.clone()));
            }
            if app
                .state()
                .pane_activity(&block)
                .iter()
                .any(|r| r.state == "blocked" && r.msg == "Review")
                && notifications.len() == 2
            {
                break;
            }
            app.wait_for_change().await?;
            app.refresh().await?;
        }
        anyhow::Ok(())
    })
    .await??;
    assert!(notifications.contains(&("Build".into(), "Review".into())));
    assert!(notifications.contains(&(String::new(), "Second notice".into())));
    assert_eq!(app.state().view.as_ref().unwrap().session_id, first);
    let size: Value = serde_json::from_str(&server.rex(&[
        "api",
        "call",
        "-s",
        &second,
        "com.superlogical.terminal.size",
        &serde_json::json!({"block_id":block,"args":{}}).to_string(),
    ])?)?;
    assert!(size["owner"].is_null());
    Ok(())
}
