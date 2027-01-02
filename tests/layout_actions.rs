mod common;

use anyhow::{Context, Result};
use common::Server;
use rex_api::workspace::{
    Direction, LayoutAction, TabOperation, TabPosition, Workspace, WorkspaceAction, WorkspaceWindow,
};

#[allow(clippy::unwrap_used)]
fn windows(workspace: &Workspace) -> &[WorkspaceWindow] {
    &workspace.state().view.as_ref().unwrap().windows
}

fn order(workspace: &Workspace) -> Vec<&str> {
    windows(workspace)
        .iter()
        .map(|w| w.window_id.as_str())
        .collect()
}

fn panes(tab: &WorkspaceWindow) -> Vec<&str> {
    tab.layers
        .iter()
        .flat_map(|l| &l.blocks)
        .map(|b| b.block_id.as_str())
        .collect()
}

fn attached(server: &Server, session: &str) -> Result<bool> {
    let reply: serde_json::Value = serde_json::from_str(&server.rex(&[
        "api",
        "call",
        "-s",
        session,
        "session.list_clients",
    ])?)?;
    Ok(reply["clients"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|client| client["info"]["name"] == "rexorz"))
}

#[tokio::test]
async fn mixed_host_split_survives_saving_and_restoring_the_layout() -> Result<()> {
    use rex_api::workspace::{SessionLayoutSpec, SessionLayoutTemplate};
    use serde_json::json;
    let controller = Server::start()?;
    controller.rex(&["new", "controller"])?;
    let mut app = Workspace::open(&controller.socket, None).await?;
    let block = panes(&windows(&app)[0])[0].to_owned();
    if app.state().server.api_revision < 45 {
        let error = app
            .apply(WorkspaceAction::Layout(LayoutAction::SplitOnHost {
                block,
                host: "host:unavailable".into(),
                direction: Direction::Right,
            }))
            .await
            .unwrap_err();
        assert_eq!(
            error.rejection().map(|r| r.code()),
            Some("revision_too_low")
        );
        app.close().await?;
        return Ok(());
    }
    let remote = Server::start()?;
    let endpoint = format!("unix://{}", remote.socket.display());
    controller.rex(&["hosts", "add", "other", &endpoint])?;
    let catalog = rex_api::raw::call_api(
        &controller.socket,
        "rexorz-tests",
        "hosts.list",
        None,
        json!({}),
    )
    .await?;
    let host = catalog["hosts"][0]["id"]
        .as_str()
        .context("saved host ID")?
        .to_owned();
    let split = WorkspaceAction::Layout(LayoutAction::SplitOnHost {
        block,
        host: host.clone(),
        direction: Direction::Right,
    });
    // After hosts.add, the controller still has to establish its own connection.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            match app.apply(split.clone()).await {
                Err(error)
                    if error.rejection().is_some_and(|reason| {
                        reason.code() == "conflict"
                            && reason.message() == "the host has not been reached"
                    }) =>
                {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await
                }
                result => break result,
            }
        }
    })
    .await??;
    let hosts = |app: &Workspace| {
        windows(app)[0].layers[0]
            .blocks
            .iter()
            .map(|b| b.host.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(hosts(&app), [None, Some(host.clone())]);
    let template = SessionLayoutTemplate::from_view("mixed".into(), app.state(), false)?;
    app.apply(WorkspaceAction::NewSessionWithLayout(SessionLayoutSpec {
        template,
        inherited_cwd: None,
    }))
    .await?;
    assert_eq!(hosts(&app), [None, Some(host)]);
    app.close().await?;
    Ok(())
}

#[tokio::test]
async fn undo_close_and_transfer_preserve_the_live_terminal() -> Result<()> {
    let server = Server::start()?;
    server.rex(&[
        "new",
        "--shell=none",
        "source",
        "--",
        "/bin/sh",
        "-c",
        "printf 'ORIGINAL_PROGRAM\\n'; exec /bin/cat",
    ])?;
    let mut app = Workspace::open(&server.socket, None).await?;
    if !app.state().server.supports_undo_close() {
        assert!(
            app.apply(WorkspaceAction::UndoClose)
                .await
                .unwrap_err()
                .rejection()
                .is_some()
        );
        app.close().await?;
        return Ok(());
    }
    let source = app
        .state()
        .view
        .as_ref()
        .context("source")?
        .session_id
        .clone();
    let tab = windows(&app)[0].window_id.clone();
    let block = panes(&windows(&app)[0])[0].to_owned();
    app.apply(WorkspaceAction::Split {
        block_id: block.clone(),
        direction: Direction::Right,
    })
    .await?;
    let split = windows(&app)[0].layers[0].layout.clone();
    let mut data = app.open_terminal(&source, &block).await?;
    tokio::time::timeout(std::time::Duration::from_secs(3), data.next_chunk())
        .await??
        .context("original stream")?;
    app.apply(WorkspaceAction::CloseBlock(block.clone()))
        .await?;
    assert!(!panes(&windows(&app)[0]).contains(&block.as_str()));
    app.apply(WorkspaceAction::UndoClose).await?;
    assert_eq!(windows(&app)[0].layers[0].layout, split);
    let mut reopened = app.open_terminal(&source, &block).await?;
    tokio::time::timeout(std::time::Duration::from_secs(3), reopened.next_chunk())
        .await??
        .context("restored stream")?;
    reopened.close().await?;
    let _ = data.close().await;

    app.apply(WorkspaceAction::NewSession).await?;
    let destination = app
        .state()
        .view
        .as_ref()
        .context("destination")?
        .session_id
        .clone();
    let destination_tab = windows(&app)[0].window_id.clone();
    app.apply(WorkspaceAction::CloseWindow(tab.clone()).in_session(source.clone()))
        .await?;
    assert_eq!(
        app.state()
            .view
            .as_ref()
            .context("selected session")?
            .session_id,
        destination
    );
    app.apply(WorkspaceAction::UndoClose).await?;
    assert_eq!(order(&app), [&tab]);
    assert_eq!(windows(&app)[0].layers[0].layout, split);

    app.apply(WorkspaceAction::NewWindow).await?;
    let source_tab = app
        .state()
        .view
        .as_ref()
        .and_then(|view| view.active_window_id.clone())
        .context("remaining tab")?;
    assert_ne!(source_tab, tab);
    app.apply(WorkspaceAction::SelectSession(destination.clone()))
        .await?;
    assert!(!attached(&server, &source)?);
    app.apply(WorkspaceAction::Layout(LayoutAction::Tabs {
        session: source.clone(),
        windows: vec![tab.clone()],
        operation: TabOperation::Close(None),
    }))
    .await?;
    assert!(
        attached(&server, &source)?,
        "Undo Close must hold the inactive session"
    );
    app.apply(WorkspaceAction::UndoClose).await?;
    app.apply(WorkspaceAction::FocusWindow(source_tab.clone()))
        .await?;

    app.apply(WorkspaceAction::Layout(LayoutAction::Tabs {
        session: source.clone(),
        windows: vec![tab.clone()],
        operation: TabOperation::Transfer {
            to: destination.clone(),
        },
    }))
    .await?;
    let selected = app.state().view.as_ref().context("selected session")?;
    assert_eq!(selected.session_id, source);
    assert_eq!(selected.active_window_id.as_ref(), Some(&source_tab));
    assert_eq!(order(&app), [&source_tab]);

    app.apply(WorkspaceAction::SelectSession(destination.clone()))
        .await?;
    assert!(
        !attached(&server, &source)?,
        "leaving the restored session detaches it"
    );
    assert_eq!(
        app.state()
            .view
            .as_ref()
            .context("destination")?
            .active_window_id
            .as_ref(),
        Some(&destination_tab)
    );
    let moved = windows(&app)
        .iter()
        .find(|window| window.window_id == tab)
        .context("moved window")?;
    assert_eq!(moved.layers[0].layout, split);
    assert!(
        server
            .rex(&["capture", "-s", &destination, "-b", &block, "--trim"])?
            .contains("ORIGINAL_PROGRAM")
    );

    app.apply(WorkspaceAction::FocusWindow(tab.clone())).await?;
    app.apply(WorkspaceAction::Layout(LayoutAction::CloseSession {
        session: destination.clone(),
        confirmed: None,
    }))
    .await?;
    assert!(
        !app.state()
            .sessions
            .iter()
            .any(|session| session.session_id == destination)
    );
    app.apply(WorkspaceAction::UndoClose).await?;
    assert_eq!(
        app.state()
            .view
            .as_ref()
            .context("restored session")?
            .session_id,
        destination
    );
    assert_eq!(
        app.state()
            .view
            .as_ref()
            .context("restored session")?
            .active_window_id
            .as_ref(),
        Some(&tab)
    );
    assert!(
        server
            .rex(&["capture", "-s", &destination, "-b", &block, "--trim"])?
            .contains("ORIGINAL_PROGRAM")
    );
    assert!(app.apply(WorkspaceAction::UndoClose).await.is_err());
    app.set_undo_close_seconds(0);
    app.apply(WorkspaceAction::NewWindow).await?;
    let temporary = app
        .state()
        .view
        .as_ref()
        .and_then(|v| v.active_window_id.clone())
        .context("temporary tab")?;
    app.apply(WorkspaceAction::CloseWindow(temporary)).await?;
    assert!(app.apply(WorkspaceAction::UndoClose).await.is_err());
    app.close().await?;
    Ok(())
}

#[tokio::test]
async fn grouped_tabs_keep_their_order_and_live_split_tree_when_merged() -> Result<()> {
    let server = Server::start()?;
    let mut app = Workspace::open(&server.socket, None).await?;
    app.apply(WorkspaceAction::NewSession).await?;
    app.apply(WorkspaceAction::NewWindow).await?;
    app.apply(WorkspaceAction::NewWindow).await?;
    let session = app
        .state()
        .view
        .as_ref()
        .context("session")?
        .session_id
        .clone();
    let [destination, first, second]: [WorkspaceWindow; 3] = windows(&app)
        .to_vec()
        .try_into()
        .map_err(|_| anyhow::anyhow!("three tabs expected"))?;
    let anchor = destination.focused_block_id.context("destination pane")?;
    let first_pane = first.focused_block_id.context("source pane")?;
    let second_pane = second.focused_block_id.context("second source pane")?;
    app.apply(WorkspaceAction::Split {
        block_id: first_pane.clone(),
        direction: Direction::Down,
    })
    .await?;
    let split_below = panes(
        windows(&app)
            .iter()
            .find(|window| window.window_id == first.window_id)
            .context("split tab")?,
    )[1]
    .to_owned();
    let grouped = |operation| {
        WorkspaceAction::Layout(LayoutAction::Tabs {
            session: session.clone(),
            windows: vec![first.window_id.clone(), second.window_id.clone()],
            operation,
        })
    };
    app.apply(grouped(TabOperation::Reorder(Some(
        destination.window_id.clone(),
    ))))
    .await?;
    assert_eq!(
        order(&app),
        [&first.window_id, &second.window_id, &destination.window_id]
    );
    let mut source_stream = app.open_terminal(&session, &first_pane).await?;
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        source_stream.next_chunk(),
    )
    .await??
    .context("source stream")?;
    app.apply(grouped(TabOperation::Merge {
        destination: destination.window_id.clone(),
        anchor: anchor.clone(),
        direction: Direction::Right,
    }))
    .await?;
    assert_eq!(order(&app), [&destination.window_id]);
    assert_eq!(
        panes(&windows(&app)[0]),
        [&anchor, &first_pane, &split_below, &second_pane]
    );
    let root = windows(&app)[0].layers[0]
        .layout
        .as_ref()
        .context("merged root")?;
    let split = root.split.as_ref().context("outer split")?;
    assert_eq!(split.direction, "horizontal");
    assert_eq!(split.after.block_id.as_deref(), Some(second_pane.as_str()));
    let source = split
        .before
        .split
        .as_ref()
        .and_then(|inner| inner.after.split.as_ref())
        .context("original source split")?;
    assert_eq!(source.direction, "vertical");
    assert_eq!(source.before.block_id.as_deref(), Some(first_pane.as_str()));
    assert_eq!(source.after.block_id.as_deref(), Some(split_below.as_str()));
    source_stream.close().await?;
    let navigate = |zoomed| {
        WorkspaceAction::Layout(LayoutAction::RestoreNavigation {
            session: session.clone(),
            window: destination.window_id.clone(),
            block: anchor.clone(),
            zoomed,
            tiled_zoomed: None,
        })
    };
    app.apply(navigate(Some(anchor.clone()))).await?;
    assert_eq!(windows(&app)[0].zoomed_block_id.as_ref(), Some(&anchor));
    app.apply(navigate(None)).await?;
    assert!(windows(&app)[0].zoomed_block_id.is_none());
    assert_eq!(windows(&app)[0].focused_block_id.as_ref(), Some(&anchor));
    app.close().await?;
    Ok(())
}

#[tokio::test]
async fn tear_out_rejects_stale_source_and_reuses_a_single_pane_tab() -> Result<()> {
    let server = Server::start()?;
    let mut app = Workspace::open(&server.socket, None).await?;
    app.apply(WorkspaceAction::NewSession).await?;
    let session = app.state().view.as_ref().unwrap().session_id.clone();
    let source = windows(&app)[0].window_id.clone();
    let block = panes(&windows(&app)[0])[0].to_owned();
    assert_eq!(app.tear_out_pane(&session, &source, &block).await?, source);
    assert_eq!(order(&app), [&source]);

    app.apply(WorkspaceAction::NewWindow).await?;
    let other = windows(&app)[1].window_id.clone();
    let anchor = panes(&windows(&app)[1])[0].to_owned();
    // Another client moves the pane after drag start, before this client refreshes.
    server.rex(&["move", &block, "right", &anchor, "-s", &session])?;
    let stale = app
        .tear_out_pane(&session, &source, &block)
        .await
        .unwrap_err();
    assert_eq!(stale.rejection().map(|r| r.code()), Some("stale_target"));
    app.refresh().await?;
    assert_eq!(order(&app), [&other]);
    assert_eq!(panes(&windows(&app)[0]).len(), 2);
    let detached = app.tear_out_pane(&session, &other, &block).await?;
    assert_eq!(order(&app), [&other, &detached]);
    assert_eq!(panes(&windows(&app)[0]), [&anchor]);
    assert_eq!(panes(&windows(&app)[1]), [&block]);
    assert_eq!(
        app.state().view.as_ref().unwrap().active_window_id.as_ref(),
        Some(&other)
    );
    app.close().await?;
    Ok(())
}

#[tokio::test]
async fn pane_drop_places_existing_blocks_and_rechecks_both_windows() -> Result<()> {
    let server = Server::start()?;
    let mut app = Workspace::open(&server.socket, None).await?;
    app.apply(WorkspaceAction::NewSession).await?;
    let session = app.state().view.as_ref().unwrap().session_id.clone();
    let first = windows(&app)[0].window_id.clone();
    let source = panes(&windows(&app)[0])[0].to_owned();
    app.apply(WorkspaceAction::Split {
        block_id: source.clone(),
        direction: Direction::Right,
    })
    .await?;
    let neighbor = windows(&app)[0].focused_block_id.clone().unwrap();
    let place = |from: &str, to: &str, anchor: &str, edge: Option<Direction>| {
        WorkspaceAction::Layout(LayoutAction::RearrangePane {
            session: session.clone(),
            window: from.into(),
            target_window: to.into(),
            block: source.clone(),
            anchor: anchor.into(),
            edge,
        })
    };
    for (edge, direction, source_first) in [
        (Some(Direction::Down), "vertical", false),
        (Some(Direction::Left), "horizontal", true),
        (Some(Direction::Up), "vertical", true),
        (Some(Direction::Right), "horizontal", false),
        (None, "horizontal", true),
    ] {
        app.apply(place(&first, &first, &neighbor, edge)).await?;
        let layout = windows(&app)[0].layers[0].layout.as_ref().unwrap();
        let split = layout.split.as_ref().unwrap();
        assert_eq!(split.direction, direction);
        let expected = if source_first {
            [&source, &neighbor]
        } else {
            [&neighbor, &source]
        };
        assert_eq!(
            [
                split.before.block_id.as_ref().unwrap(),
                split.after.block_id.as_ref().unwrap()
            ],
            expected
        );
    }

    app.apply(WorkspaceAction::NewWindow).await?;
    let second = windows(&app)[1].window_id.clone();
    let other = panes(&windows(&app)[1])[0].to_owned();
    let rejected = app
        .apply(place(&first, &second, &other, None))
        .await
        .unwrap_err();
    assert!(rejected.rejection().is_some());

    // Another client moves the dragged pane after the drag begins. Rex would allow
    // these IDs across windows, so use the live view to catch a stale drop.
    server.rex(&["move", &source, "below", &other, "-s", &session])?;
    for stale in [
        place(&second, &first, &other, Some(Direction::Left)),
        place(&first, &first, &neighbor, Some(Direction::Up)),
    ] {
        let rejected = app.apply(stale).await.unwrap_err();
        assert!(rejected.rejection().is_some());
    }
    app.apply(place(&second, &first, &neighbor, Some(Direction::Up)))
        .await?;
    assert_eq!(panes(&windows(&app)[1]), [&other]);
    let split = windows(&app)[0].layers[0]
        .layout
        .as_ref()
        .unwrap()
        .split
        .as_ref()
        .unwrap();
    assert_eq!(split.direction, "vertical");
    assert_eq!(split.before.block_id.as_ref(), Some(&source));
    assert_eq!(split.after.block_id.as_ref(), Some(&neighbor));
    app.close().await?;
    Ok(())
}

#[tokio::test]
async fn tab_order_preserves_identity_and_bulk_close_keeps_selected_tab() -> Result<()> {
    let server = Server::start()?;
    let mut app = Workspace::open(&server.socket, None).await?;
    app.apply(WorkspaceAction::NewSession).await?;
    app.apply(WorkspaceAction::NewWindow).await?;
    app.apply(WorkspaceAction::NewWindow).await?;
    let [a, b, c]: [String; 3] = order(&app)
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let move_to = |position| {
        WorkspaceAction::Layout(LayoutAction::MoveTab {
            window_id: c.clone(),
            position,
        })
    };
    app.apply(move_to(TabPosition::Backward)).await?;
    assert_eq!(order(&app), [&a, &c, &b]);
    app.apply(move_to(TabPosition::Forward)).await?;
    assert_eq!(order(&app), [&a, &b, &c]);
    assert_eq!(
        app.state().view.as_ref().unwrap().active_window_id.as_ref(),
        Some(&c)
    );
    assert!(app.apply(move_to(TabPosition::Forward)).await.is_err());
    let approved = windows(&app)
        .iter()
        .filter(|tab| tab.window_id != b)
        .flat_map(panes)
        .map(str::to_owned)
        .collect();
    let view = app.state().view.as_ref().unwrap();
    let earlier = panes(&view.windows[0])[0];
    // Another client adds a pane to a tab while the approval sheet is open.
    server.rex(&[
        "api",
        "call",
        "-s",
        &view.session_id,
        "session.new_split",
        &serde_json::json!({"anchor_id":earlier,"direction":"vertical","side":"after","layout":{
            "block":{"flavor":"com.superlogical.terminal.shell"}}})
        .to_string(),
    ])?;
    assert!(
        app.apply(WorkspaceAction::Layout(LayoutAction::CloseOtherTabs {
            window_id: b.clone(),
            confirmed: Some(approved),
        }))
        .await
        .is_err()
    );
    app.apply(WorkspaceAction::Refresh).await?;
    assert_eq!(panes(&windows(&app)[0]).len(), 2);
    assert_eq!(order(&app), [&a, &b, &c]);
    assert!(
        app.apply(WorkspaceAction::Layout(LayoutAction::CloseOtherTabs {
            confirmed: None,
            window_id: "missing".into()
        }))
        .await
        .is_err()
    );
    assert_eq!(order(&app), [&a, &b, &c]);
    app.apply(WorkspaceAction::Layout(LayoutAction::CloseOtherTabs {
        confirmed: None,
        window_id: b.clone(),
    }))
    .await?;
    assert_eq!(order(&app), [&b]);
    app.close().await?;
    Ok(())
}

#[tokio::test]
async fn balance_and_move_preserve_running_terminal_and_close_only_sibling_panes() -> Result<()> {
    let server = Server::start()?;
    server.rex(&[
        "new",
        "--shell=none",
        "layout",
        "--",
        "/bin/sh",
        "-c",
        "echo original-running-pty; exec /bin/cat",
    ])?;
    let mut app = Workspace::open(&server.socket, None).await?;
    let session = app.state().view.as_ref().unwrap().session_id.clone();
    let root = windows(&app)[0].window_id.clone();
    let original = panes(&windows(&app)[0])[0].to_owned();
    app.apply(WorkspaceAction::Split {
        block_id: original.clone(),
        direction: Direction::Right,
    })
    .await?;
    let middle = windows(&app)[0].focused_block_id.clone().unwrap();
    app.apply(WorkspaceAction::Split {
        block_id: middle.clone(),
        direction: Direction::Right,
    })
    .await?;
    let right = windows(&app)[0].focused_block_id.clone().unwrap();
    app.apply(WorkspaceAction::Split {
        block_id: right.clone(),
        direction: Direction::Down,
    })
    .await?;
    let bottom = windows(&app)[0].focused_block_id.clone().unwrap();
    app.apply(WorkspaceAction::ResizeSplit {
        direction: Direction::Down,
        before: right.clone(),
        after: bottom.clone(),
        ratio: 0.7,
    })
    .await?;
    app.apply(WorkspaceAction::Layout(LayoutAction::Balance {
        window_id: root.clone(),
    }))
    .await?;
    let tree = windows(&app)[0].layers[0]
        .layout
        .as_ref()
        .unwrap()
        .split
        .as_ref()
        .unwrap();
    assert!((tree.ratio - 1.0 / 3.0).abs() < 0.0001);
    let pair = tree.after.split.as_ref().unwrap();
    assert_eq!(pair.ratio, 0.5);
    assert_eq!(pair.after.split.as_ref().unwrap().ratio, 0.5);
    app.apply(WorkspaceAction::FocusBlock(original.clone()))
        .await?;
    app.apply(WorkspaceAction::Layout(LayoutAction::MovePane {
        window_id: root.clone(),
        block_id: original.clone(),
        destination: None,
    }))
    .await?;
    let tab = windows(&app)[1].window_id.clone();
    assert_eq!(panes(&windows(&app)[1]), [&original]);
    assert_eq!(windows(&app)[1].focused_block_id.as_ref(), Some(&original));
    assert_eq!(panes(&windows(&app)[0]).len(), 3);
    app.apply(WorkspaceAction::NewWindow).await?;
    let third = windows(&app)[2].window_id.clone();
    let neighbor = panes(&windows(&app)[2])[0].to_owned();
    app.apply(WorkspaceAction::FocusBlock(original.clone()))
        .await?;
    app.apply(WorkspaceAction::Layout(LayoutAction::MovePane {
        window_id: tab,
        block_id: original.clone(),
        destination: Some(third.clone()),
    }))
    .await?;
    assert_eq!(order(&app), [&root, &third]);
    assert_eq!(panes(&windows(&app)[1]).len(), 2);
    assert!(panes(&windows(&app)[1]).contains(&neighbor.as_str()));
    assert_eq!(
        app.state().view.as_ref().unwrap().active_window_id.as_ref(),
        Some(&third)
    );
    assert!(
        app.apply(WorkspaceAction::Layout(LayoutAction::CloseOtherPanes {
            confirmed: None,
            window_id: root.clone(),
            block_id: original.clone()
        }))
        .await
        .is_err()
    );
    assert_eq!(panes(&windows(&app)[0]).len(), 3);
    app.apply(WorkspaceAction::Layout(LayoutAction::CloseOtherPanes {
        confirmed: None,
        window_id: third,
        block_id: original.clone(),
    }))
    .await?;
    assert_eq!(panes(&windows(&app)[1]), [&original]);
    assert_eq!(panes(&windows(&app)[0]).len(), 3);
    assert!(
        server
            .rex(&["capture", "-s", &session, "-b", &original, "--trim"])?
            .contains("original-running-pty")
    );
    app.close().await?;
    Ok(())
}

#[tokio::test]
async fn autobalance_preserves_a_dragged_divider_and_rebalances_its_children() -> Result<()> {
    let server = Server::start()?;
    server.rex(&["new", "--shell=none", "auto-balance", "--", "/bin/cat"])?;
    let mut app = Workspace::open(&server.socket, None).await?;
    let tab_id = windows(&app)[0].window_id.clone();
    let left = panes(&windows(&app)[0])[0].to_owned();
    app.apply(WorkspaceAction::Split {
        block_id: left.clone(),
        direction: Direction::Right,
    })
    .await?;
    let middle = windows(&app)[0].focused_block_id.clone().unwrap();
    app.apply(WorkspaceAction::Split {
        block_id: middle.clone(),
        direction: Direction::Right,
    })
    .await?;
    let right = windows(&app)[0].focused_block_id.clone().unwrap();
    for (before, after, ratio) in [(left, middle.clone(), 0.29), (middle, right, 0.78)] {
        app.apply(WorkspaceAction::ResizeSplit {
            before,
            after,
            ratio,
            direction: Direction::Right,
        })
        .await?;
    }
    let root = windows(&app)[0].layers[0]
        .layout
        .as_ref()
        .unwrap()
        .split
        .as_ref()
        .unwrap();
    let preserved = std::collections::HashSet::from([root.split_id.clone()]);
    app.apply(WorkspaceAction::Layout(LayoutAction::AutoBalance {
        previous_splits: std::collections::HashSet::new(),
        window_id: tab_id,
        preserved,
    }))
    .await?;
    let root = windows(&app)[0].layers[0]
        .layout
        .as_ref()
        .unwrap()
        .split
        .as_ref()
        .unwrap();
    assert!((root.ratio - 0.29).abs() < 0.0001);
    assert!((root.after.split.as_ref().unwrap().ratio - 0.5).abs() < 0.0001);
    app.close().await?;
    Ok(())
}

async fn three_tabs_with_middle_split(app: &mut Workspace) -> Result<String> {
    app.apply(WorkspaceAction::NewSession).await?;
    app.apply(WorkspaceAction::NewWindow).await?;
    app.apply(WorkspaceAction::Split {
        block_id: panes(&windows(app)[1])[0].to_owned(),
        direction: Direction::Right,
    })
    .await?;
    app.apply(WorkspaceAction::NewWindow).await?;
    Ok(app
        .state()
        .view
        .as_ref()
        .context("session")?
        .session_id
        .clone())
}

#[tokio::test]
async fn group_close_spares_new_and_moved_panes() -> Result<()> {
    use std::time::Duration;

    let server = Server::start()?;
    let mut app = Workspace::open(&server.socket, None).await?;
    let session = three_tabs_with_middle_split(&mut app).await?;
    let kept = windows(&app)[2].window_id.clone();
    let tabs = &windows(&app)[..2];
    let anchor = panes(&tabs[1])[0].to_owned();
    let moving = panes(&tabs[1])[1].to_owned();
    let selected = tabs.iter().map(|tab| tab.window_id.clone()).collect();
    let approved = tabs.iter().flat_map(panes).map(str::to_owned).collect();
    let second = tabs[1].window_id.clone();
    let mut other = Workspace::open(&server.socket, Some(&session)).await?;
    let mut close = Box::pin(app.apply(WorkspaceAction::Layout(LayoutAction::Tabs {
        session,
        windows: selected,
        operation: TabOperation::Close(Some(approved)),
    })));

    // Poll one RPC at a time so the second client can act between tab closes.
    tokio::time::timeout(Duration::from_secs(5), async {
        while windows(&other).len() == 3 {
            assert!(futures_util::poll!(&mut close).is_pending());
            other.apply(WorkspaceAction::Refresh).await?;
        }
        anyhow::Ok(())
    })
    .await??;
    assert_eq!(windows(&other).len(), 2);
    other
        .apply(WorkspaceAction::Layout(LayoutAction::MovePane {
            window_id: second.clone(),
            block_id: moving.clone(),
            destination: Some(kept.clone()),
        }))
        .await?;
    other
        .apply(WorkspaceAction::Split {
            block_id: anchor.clone(),
            direction: Direction::Right,
        })
        .await?;
    let tab = windows(&other)
        .iter()
        .find(|w| w.window_id == second)
        .context("second tab")?;
    let added = panes(tab)
        .into_iter()
        .find(|id| *id != anchor)
        .context("new pane")?
        .to_owned();
    close.await?;
    assert_eq!(order(&app), [&second, &kept]);
    assert_eq!(panes(&windows(&app)[0]), [&added]);
    assert!(panes(&windows(&app)[1]).contains(&moving.as_str()));
    other.close().await?;
    app.close().await?;
    Ok(())
}

#[tokio::test]
async fn undo_holds_survive_session_switches_until_the_last_restore() -> Result<()> {
    let server = Server::start()?;
    let mut app = Workspace::open(&server.socket, None).await?;
    if !app.state().server.supports_undo_close() {
        return Ok(());
    }
    app.apply(WorkspaceAction::NewSession).await?;
    let other = app
        .state()
        .view
        .as_ref()
        .context("first session")?
        .session_id
        .clone();
    let session = three_tabs_with_middle_split(&mut app).await?;
    let first = windows(&app)[0].window_id.clone();
    let second = windows(&app)[1].window_id.clone();
    app.apply(WorkspaceAction::Layout(LayoutAction::Tabs {
        session: session.clone(),
        windows: vec![first.clone(), second.clone()],
        operation: TabOperation::Close(None),
    }))
    .await?;
    // Group closes target individual panes, so each Undo restores one pane.
    for expected in 1..=3 {
        app.apply(WorkspaceAction::SelectSession(other.clone()))
            .await?;
        assert!(attached(&server, &session)?);
        app.apply(WorkspaceAction::UndoClose).await?;
        assert_eq!(windows(&app).iter().flat_map(panes).count(), expected + 1);
    }
    assert_eq!(order(&app)[..2], [&first, &second]);
    let approved = panes(&windows(&app)[1])
        .into_iter()
        .map(str::to_owned)
        .collect();
    app.apply(WorkspaceAction::SelectSession(other)).await?;
    assert!(!attached(&server, &session)?);
    app.apply(WorkspaceAction::Layout(LayoutAction::Tabs {
        session,
        windows: vec![second],
        operation: TabOperation::Close(Some(approved)),
    }))
    .await?;
    app.apply(WorkspaceAction::UndoClose).await?;
    assert_eq!(panes(&windows(&app)[1]).len(), 1);
    app.apply(WorkspaceAction::UndoClose).await?;
    assert_eq!(panes(&windows(&app)[1]).len(), 2);
    app.close().await?;
    Ok(())
}

#[tokio::test]
async fn switching_releases_live_terminal_ownership_without_losing_tab_undo() -> Result<()> {
    use rex_api::connection::Input;

    let server = Server::start()?;
    let mut app = Workspace::open(&server.socket, None).await?;
    if !app.state().server.supports_undo_close() {
        return Ok(());
    }
    let session = three_tabs_with_middle_split(&mut app).await?;
    let live = panes(&windows(&app)[2])[0].to_owned();
    let owner = || -> Result<serde_json::Value> {
        let size: serde_json::Value = serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "-s",
            &session,
            "com.superlogical.terminal.size",
            &serde_json::json!({"block_id":live, "args":{}}).to_string(),
        ])?)?;
        Ok(size["owner"].clone())
    };
    let mut data = app.open_terminal(&session, &live).await?;
    app.terminal_input(
        &session,
        &live,
        Input::Resize {
            cols: 80,
            rows: 24,
            cell_width_px: 9,
            cell_height_px: 18,
        },
    )
    .await?;
    assert!(owner()?.is_string());
    let tab = &windows(&app)[1];
    let split = tab.layers[0].layout.clone();
    app.apply(WorkspaceAction::Layout(LayoutAction::Tabs {
        session: session.clone(),
        windows: vec![tab.window_id.clone()],
        operation: TabOperation::Close(None),
    }))
    .await?;
    app.apply(WorkspaceAction::NewSession).await?;
    data.close().await?;
    app.release_terminal(&session, &live).await?;
    assert!(owner()?.is_null());
    app.apply(WorkspaceAction::UndoClose).await?;
    assert_eq!(windows(&app)[1].layers[0].layout, split);
    app.close().await?;
    Ok(())
}
