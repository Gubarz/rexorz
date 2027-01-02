//! Live protocol checks require Rex 1.1.0-preview.5 or newer on PATH.
mod common;

use anyhow::{Context, Result, ensure};
use common::Server;
use rex_api::{
    connection::Input,
    prompt::{PromptAnswer, PromptEvent, PromptKind},
    workspace::{Workspace, action::ActionOrigin, keymap::KeymapRequest},
};
use rex_terminal_model::TerminalMirror;
use serde_json::{Value, json};
use std::{fs, time::Duration};

async fn browser(server: &Server) -> Result<(Workspace, String, String)> {
    let created: Value = serde_json::from_str(&server.rex(&["new", "--json", "files"])?)?;
    let session = created["session_id"].as_str().context("missing session")?;
    let mut workspace = Workspace::open(&server.socket, Some(session)).await?;
    ensure!(
        workspace.state().server.supports_block_actions(),
        "requires Rex 1.1.0-preview.5 or newer"
    );
    let root = server.socket.parent().context("missing test directory")?;
    fs::write(root.join("protocol-fixture"), [])?;
    fs::write(root.join("other-entry"), [])?;
    let block: Value = serde_json::from_str(&server.rex(&[
        "block",
        "new",
        "-s",
        session,
        "com.superlogical.fs.browser",
        "--json",
    ])?)?;
    let block = block["block_ids"][0].as_str().context("missing browser")?;
    workspace.refresh_active_view().await?;
    workspace
        .terminal_input(
            session,
            block,
            Input::Resize {
                cols: 73,
                rows: 18,
                cell_width_px: 8,
                cell_height_px: 16,
            },
        )
        .await?;
    Ok((workspace, session.into(), block.into()))
}

#[tokio::test]
async fn local_diagnostics_use_the_existing_workspace_client() -> Result<()> {
    let server = Server::start()?;
    server.rex(&["new", "local"])?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    assert_eq!(workspace.state().server.transport.as_deref(), Some("unix"));
    // Abandon one request and await the other two out of order on the same socket.
    drop(workspace.begin_server_diagnostics()?);
    let first = workspace.begin_server_diagnostics()?;
    let second = workspace.begin_server_diagnostics()?;
    for snapshot in [second.await?, first.await?] {
        assert_eq!(snapshot.counts.sessions, Some(1));
        assert_eq!(snapshot.counts.clients, Some(1));
        assert_eq!(snapshot.counts.blocks, Some(1));
        assert!(snapshot.queues.client_events.is_some());
    }
    workspace.close().await?;
    Ok(())
}

#[tokio::test]
async fn client_keymap_preserves_palette_visibility_and_effective_keys() -> Result<()> {
    let server = Server::start()?;
    let (mut workspace, _, _) = browser(&server).await?;
    workspace.configure_keys(KeymapRequest::default()).await?;
    let keymap = workspace
        .state()
        .keymap
        .as_deref()
        .context("missing keymap")?;
    let actions = &keymap.actions;
    for (method, key) in [
        ("filter", "/"),
        ("page_up", "pgup"),
        ("page_down", "pgdown"),
    ] {
        let name = format!("com.superlogical.fs.{method}");
        let action = actions.iter().find(|a| a.name == name).context(name)?;
        assert!(action.keys.iter().any(|k| k.key == key), "{action:?}");
    }
    assert!(
        actions
            .iter()
            .any(|a| a.name == "com.superlogical.fs.select_next" && a.no_palette)
    );
    workspace.close().await?;
    Ok(())
}

#[tokio::test]
async fn live_shortcuts_follow_the_filter_and_hidden_toggle() -> Result<()> {
    let server = Server::start()?;
    let (mut workspace, session, block) = browser(&server).await?;
    let before = workspace.begin_block_shortcuts(&session, &block)?.await?;
    assert!(
        before
            .actions
            .iter()
            .any(|a| a.method.as_deref() == Some("filter"))
    );
    assert!(
        before
            .actions
            .iter()
            .any(|a| a.action.as_deref() == Some("toggle_hidden") && !a.checked)
    );
    assert!(
        !before
            .actions
            .iter()
            .any(|a| a.action.as_deref() == Some("clear_filter"))
    );
    for (method, args) in [
        ("filter", json!({"text":"fixture"})),
        ("toggle_hidden", json!({})),
    ] {
        let (_, action) = workspace.begin_routed_action(
            &format!("com.superlogical.fs.{method}"),
            &args,
            ActionOrigin::Palette,
            Some(&block),
            vec![],
        )?;
        workspace.finish_server_action(action.await?).await?;
    }
    let after = workspace.begin_block_shortcuts(&session, &block)?.await?;
    assert!(
        after
            .actions
            .iter()
            .any(|a| a.action.as_deref() == Some("clear_filter"))
    );
    assert!(
        after
            .actions
            .iter()
            .any(|a| a.action.as_deref() == Some("toggle_hidden") && a.checked)
    );
    let mut data = workspace.open_terminal(&session, &block).await?;
    let mut mirror = TerminalMirror::new(data.channel_nonce());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !mirror.is_ready() {
            mirror.push(&data.next_chunk().await?.context("file browser closed")?)?;
        }
        anyhow::Ok(())
    })
    .await??;
    let text = mirror.viewport()?;
    assert!(
        text.contains("protocol-fixture") && !text.contains("other-entry"),
        "{text}"
    );
    data.close().await?;
    workspace.close().await?;
    Ok(())
}

#[tokio::test]
async fn menu_targets_the_clicked_row_and_prompts_on_the_same_connection() -> Result<()> {
    let server = Server::start()?;
    let (mut workspace, session, block) = browser(&server).await?;
    let mut paths = Vec::new();
    for row in [1, 2] {
        let menu = workspace
            .begin_block_menu(&session, &block, 4, row)?
            .await?;
        let rename = menu
            .items
            .iter()
            .find(|item| item.state.action.as_deref() == Some("rename"))
            .context("missing rename")?;
        paths.push(
            rename.state.args["path"]
                .as_str()
                .context("missing path")?
                .to_owned(),
        );
    }
    assert_ne!(paths[0], paths[1]);
    let (replies, mut prompts) = workspace.enable_prompts()?;
    let (_, action) = workspace.begin_routed_action(
        "com.superlogical.fs.rename",
        &json!({"path": paths[1]}),
        ActionOrigin::Palette,
        Some(&block),
        vec![],
    )?;
    tokio::time::timeout(Duration::from_secs(5), async {
        let Some(PromptEvent::Requested(request)) = prompts.recv().await else {
            anyhow::bail!("expected a file browser rename prompt");
        };
        let name = std::path::Path::new(&paths[1]).file_name().context("missing filename")?;
        assert!(matches!(request.kind, PromptKind::Input { value } if value == name.to_string_lossy()));
        replies.reply(request.call_id.clone(), PromptAnswer::Cancel)?;
        assert!(matches!(prompts.recv().await, Some(PromptEvent::Ended { call_id, .. }) if call_id == request.call_id));
        workspace.finish_server_action(action.await?).await?;
        anyhow::Ok(())
    }).await.context("waiting for the block's rename prompt and reply")??;
    workspace.close().await?;
    Ok(())
}

#[tokio::test]
async fn target_ordinal_uses_the_workspace_session_for_completion_and_resolution() -> Result<()> {
    use rex_api::workspace::{
        LayoutAction,
        queries::{TargetKind, TargetResolution},
    };

    let server = Server::start()?;
    let created: Value = serde_json::from_str(&server.rex(&["new", "--json", "local"])?)?;
    let session = created["session_id"].as_str().context("missing session")?;
    let window = created["initial_windows"][0]["window_id"]
        .as_str()
        .context("missing window")?;
    // Both sessions have a window numbered 1.
    server.rex(&["new", "other"])?;
    let mut workspace = Workspace::open(&server.socket, Some(session)).await?;
    let completion = workspace.begin_target_completion("1")?;
    let resolution = workspace.begin_target_resolution("1")?;
    let TargetResolution::Resolved(action) = resolution.await? else {
        anyhow::bail!("expected a unique window in the workspace session");
    };
    assert_eq!(
        action,
        LayoutAction::Navigate {
            session: session.into(),
            window: Some(window.into()),
            block: None,
        }
    );
    let completions = completion.await?;
    let mut exact = completions.completions.iter().filter(|entry| {
        entry.value.as_deref() == Some("1") && matches!(entry.target.kind, TargetKind::Window(1))
    });
    assert_eq!(exact.next().context("missing ordinal")?.target.id, window);
    assert!(exact.next().is_none());
    workspace.close().await?;
    Ok(())
}
