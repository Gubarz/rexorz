mod common;

use anyhow::{Context, Result};
use common::Server;
use rex_client::workspace::{Direction, Workspace, WorkspaceAction::*, WorkspaceWindow};

#[allow(clippy::expect_used)]
fn tab(workspace: &Workspace) -> &WorkspaceWindow {
    &workspace
        .state()
        .view
        .as_ref()
        .expect("attached session")
        .windows[0]
}

#[tokio::test]
async fn floating_layers_keep_their_window_coordinates_focus_stack_and_terminals() -> Result<()> {
    let server = Server::start()?;
    server.rex(&[
        "new",
        "--shell=none",
        "layers",
        "--",
        "/bin/sh",
        "-c",
        "echo tile-survives; exec /bin/cat",
    ])?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    let root = tab(&workspace)
        .focused_block_id
        .clone()
        .context("focused tiled block")?;
    let window = tab(&workspace).window_id.clone();
    let rect = [0.1, 0.2, 0.6, 0.5];
    workspace
        .apply(NewFloating {
            window_id: window.clone(),
            bounds: rect,
        })
        .await?;
    let front = tab(&workspace).layers.last().unwrap().clone();
    assert_eq!(front.kind, "floating");
    assert_eq!(front.bounds, rect);
    assert_eq!(front.layout.as_ref().unwrap().rect, rect);
    let terminal = front.blocks[0].block_id.clone();
    assert_eq!(
        tab(&workspace).focused_block_id.as_deref(),
        Some(terminal.as_str())
    );

    workspace
        .apply(Split {
            block_id: terminal.clone(),
            direction: Direction::Right,
        })
        .await?;
    let split = tab(&workspace)
        .layers
        .last()
        .unwrap()
        .layout
        .as_ref()
        .unwrap()
        .split
        .as_ref()
        .unwrap();
    assert_eq!(split.before.rect, [0.1, 0.2, 0.3, 0.5]);
    assert_eq!(split.after.rect, [0.4, 0.2, 0.3, 0.5]);
    let moved = [0.25, 0.1, 0.5, 0.7];
    workspace
        .apply(ResizeFloating {
            layer_id: front.layer_id.clone(),
            bounds: moved,
        })
        .await?;
    assert_eq!(
        tab(&workspace)
            .layers
            .last()
            .unwrap()
            .layout
            .as_ref()
            .unwrap()
            .rect,
        moved
    );
    workspace
        .apply(NewFloating {
            window_id: window,
            bounds: rect,
        })
        .await?;
    let second = tab(&workspace).layers.last().unwrap().layer_id.clone();
    workspace.apply(RaiseLayer(front.layer_id.clone())).await?;
    assert_eq!(
        tab(&workspace).layers.last().unwrap().layer_id,
        front.layer_id
    );
    workspace
        .apply(SetFloatingGroup {
            layers: vec![front.layer_id.clone(), second.clone()],
            minimized: true,
        })
        .await?;
    assert_eq!(
        tab(&workspace).focused_block_id.as_deref(),
        Some(root.as_str())
    );
    assert!(
        tab(&workspace).layers[1..]
            .iter()
            .all(|l| l.state.as_deref() == Some("minimized"))
    );
    workspace
        .apply(SetFloating {
            layer_id: front.layer_id.clone(),
            minimized: false,
            focus: true,
        })
        .await?;
    assert_eq!(
        tab(&workspace).layers.last().unwrap().layer_id,
        front.layer_id
    );
    assert_eq!(tab(&workspace).layers.last().unwrap().bounds, moved);
    assert!(
        tab(&workspace)
            .layers
            .last()
            .unwrap()
            .blocks
            .iter()
            .any(|b| b.block_id == terminal)
    );

    workspace
        .apply(DockBlock {
            block_id: terminal.clone(),
            anchor: root.clone(),
        })
        .await?;
    assert!(
        tab(&workspace).layers[0]
            .blocks
            .iter()
            .any(|b| b.block_id == terminal)
    );
    workspace
        .apply(FloatBlock {
            block_id: root.clone(),
            bounds: rect,
        })
        .await?;
    assert_eq!(
        tab(&workspace).layers.last().unwrap().blocks[0].block_id,
        root
    );
    let session = &workspace.state().view.as_ref().unwrap().session_id;
    let output = server.rex(&[
        "api",
        "call",
        "-s",
        session,
        "com.superlogical.terminal.format",
        &serde_json::json!({"block_id":root,"args":{"format":"text"}}).to_string(),
    ])?;
    assert!(output.contains("tile-survives"));
    workspace.close().await?;
    Ok(())
}
