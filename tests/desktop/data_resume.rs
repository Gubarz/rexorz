use super::*;
use crate::workspace::workspace_worker::test_server::Server;
use crate::workspace::workspace_worker::{WorkspaceLaunch, WorkspaceUpdate, WorkspaceWorker};
use std::path::Path;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{UnixListener, UnixStream},
    task::AbortHandle,
};

fn start_server() -> Result<Option<Server>> {
    match std::process::Command::new("rex").arg("version").output() {
        Ok(_) => Server::start().map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

#[tokio::test]
async fn full_frame_slot_during_smooth_resize_does_not_delay_the_pty() -> Result<()> {
    let Some(server) = start_server()? else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let measured = dir.path().join("size");
    server.rex(&[
        "new",
        "--shell=none",
        "resize",
        "--",
        "/bin/sh",
        "-c",
        r#"read -r line && stty size > "$1"; exec /bin/cat"#,
        "sh",
        measured.to_str().unwrap(),
    ])?;
    let view: serde_json::Value =
        serde_json::from_str(&server.rex(&["api", "call", "-s", "resize", "session.view"])?)?;
    let (worker, commands, mut frames) = Worker::start(
        PaneTarget::Pinned {
            socket: server.socket.clone(),
            session: None,
            startup: None,
            remote: false,
            block: view["windows"][0]["focused_block_id"]
                .as_str()
                .context("terminal")?
                .into(),
        },
        false,
    )?;
    let result = time::timeout(Duration::from_secs(5), async {
        assert!(matches!(frames.recv().await?, Update::Session(_)));
        while !frames.is_full() {
            time::sleep(Duration::from_millis(5)).await;
        }
        // Leave the initial frame in its slot while a drag and typing reach the worker.
        for cols in 90..=130 {
            commands.send(Command::Input {
                event: Input::Resize {
                    cols,
                    rows: 39,
                    cell_width_px: 8,
                    cell_height_px: 16,
                },
                reply: None,
                preview_resize: true,
            })?;
        }
        commands.send(Command::Input {
            event: Input::Paste("measure\r".into()),
            reply: None,
            preview_resize: false,
        })?;
        loop {
            if let Ok(size) = std::fs::read_to_string(&measured)
                && !size.is_empty()
            {
                assert_eq!(size.trim(), "39 130");
                return anyhow::Ok(());
            }
            time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    worker.close()?;
    result?
}

#[tokio::test]
async fn pinned_pane_shows_ordered_output_while_its_input_receipts_are_outstanding() -> Result<()> {
    let Some(server) = start_server()? else {
        return Ok(());
    };
    server.rex(&[
        "new",
        "--shell=none",
        "typing",
        "--",
        "/bin/sh",
        "-c",
        "stty -echo; echo ready; exec /bin/cat",
    ])?;
    let view: serde_json::Value =
        serde_json::from_str(&server.rex(&["api", "call", "-s", "typing", "session.view"])?)?;
    let block = view["windows"][0]["focused_block_id"]
        .as_str()
        .context("terminal")?;
    time::timeout(Duration::from_secs(5), async {
        let (updates, _) = async_channel::bounded(1);
        let mut pane = PaneConnection::open(
            PaneTarget::Pinned {
                socket: server.socket.clone(),
                session: None,
                startup: None,
                remote: false,
                block: block.into(),
            },
            &updates,
        )
        .await?;
        let mut mirror = TerminalMirror::new(pane.channel_nonce());
        until_text(&mut pane, &mut mirror, "ready").await?;
        let resize = pane
            .begin_input(Input::Resize {
                cols: 85,
                rows: 24,
                cell_width_px: 8,
                cell_height_px: 16,
            })
            .await?;
        let first = pane.begin_input(Input::Paste("first-".into())).await?;
        let second = pane.begin_input(Input::Paste("second\r".into())).await?;
        until_text(&mut pane, &mut mirror, "first-second").await?;
        assert_eq!(mirror.viewport()?.matches("first-second").count(), 1);
        resize.await?;
        first.await?;
        second.await?;
        pane.close().await?;
        anyhow::Ok(())
    })
    .await?
}

// A private relay can sever one upgraded data socket while leaving the real Rex
// control connection alive. It never parses or generates a Rex data frame.
async fn relay(
    listener: UnixListener,
    upstream: PathBuf,
    data_sockets: mpsc::UnboundedSender<AbortHandle>,
    mut hold_data: Option<(usize, oneshot::Receiver<()>)>,
    outage: Option<Duration>,
) -> Result<()> {
    let mut outage_until = None;
    let mut data_count = 0;
    loop {
        let (mut client, _) = listener.accept().await?;
        let mut server = UnixStream::connect(&upstream).await?;
        let mut line = Vec::new();
        while line.last() != Some(&b'\n') && line.len() < 256 {
            line.push(client.read_u8().await?);
        }
        let is_data = line.starts_with(b"GET /api/data ");
        let mut hold = None;
        if is_data {
            if outage_until.is_some_and(|until| time::Instant::now() < until) {
                continue;
            }
            data_count += 1;
            if hold_data
                .as_ref()
                .is_some_and(|(nth, _)| *nth == data_count)
            {
                hold = hold_data.take().map(|(_, signal)| signal);
                outage_until = outage.map(|duration| time::Instant::now() + duration);
            }
        }
        let proxy = tokio::spawn(async move {
            if let Some(hold) = hold {
                let _ = hold.await;
            }
            server.write_all(&line).await?;
            copy_bidirectional(&mut client, &mut server).await
        });
        if is_data {
            data_sockets.send(proxy.abort_handle())?;
        }
    }
}

async fn until_text(
    pane: &mut PaneConnection,
    mirror: &mut TerminalMirror,
    text: &str,
) -> Result<()> {
    while !mirror.is_ready() || !mirror.viewport()?.contains(text) {
        let chunk = pane.next_chunk().await;
        anyhow::ensure!(matches!(
            pane.accept_chunk(chunk, mirror).await?,
            DataStep::Continue
        ));
    }
    Ok(())
}

async fn cut(
    socket: AbortHandle,
    pane: &mut PaneConnection,
    mirror: &mut TerminalMirror,
) -> Result<DataStep> {
    socket.abort();
    loop {
        let chunk = pane.next_chunk().await;
        let interrupted = chunk.is_err();
        let step = pane.accept_chunk(chunk, mirror).await?;
        if interrupted {
            return Ok(step);
        }
        anyhow::ensure!(matches!(step, DataStep::Continue));
    }
}

async fn exercise(
    socket: &Path,
    mut sockets: mpsc::UnboundedReceiver<AbortHandle>,
    remote: bool,
) -> Result<()> {
    let (_workspace, updates) = WorkspaceWorker::start(
        socket.to_owned(),
        None,
        false,
        WorkspaceLaunch {
            remote,
            ..Default::default()
        },
    )?;
    let (state, connection) = loop {
        if let WorkspaceUpdate::Connected { state, commands } = updates.recv().await? {
            break (state, commands);
        }
    };
    let view = state.view.as_ref().context("session")?;
    let session = view.session_id.clone();
    let block = view.windows[0]
        .focused_block_id
        .clone()
        .context("terminal")?;
    let target = || PaneTarget::Workspace {
        connection: connection.clone(),
        session: session.clone(),
        block: block.clone(),
    };
    if remote {
        sockets
            .recv()
            .await
            .context("prefetched data socket")?
            .abort();
    }
    let (updates, _) = async_channel::bounded(1);
    let mut pane = PaneConnection::open(target(), &updates).await?;
    let mut mirror = TerminalMirror::new(pane.channel_nonce());
    until_text(&mut pane, &mut mirror, "ready").await?;
    let nonce = pane.channel_nonce();

    // Each successful resume rotates the token. Both retain the replica, and
    // neither starts the original snapshot again or resends the paste.
    for marker in ["first-once", "second-once"] {
        let socket = sockets.recv().await.context("active data socket")?;
        assert!(matches!(
            cut(socket, &mut pane, &mut mirror).await?,
            DataStep::Continue
        ));
        assert_eq!(pane.channel_nonce(), nonce);
        pane.input(Input::Paste(format!("{marker}\r"))).await?;
        until_text(&mut pane, &mut mirror, marker).await?;
        assert_eq!(mirror.viewport()?.matches(marker).count(), 1);
    }

    // A complete frame can be in library read-ahead when the socket drops.
    // Deliberately leave these bytes outside the decoder. The server refuses
    // the smaller offset, and the worker opens a new ticket on the same client.
    pane.input(Input::Paste("pending-once\r".into())).await?;
    pane.next_chunk().await?.context("unapplied live output")?;
    let socket = sockets.recv().await.context("latest data socket")?;
    assert!(matches!(
        cut(socket, &mut pane, &mut mirror).await?,
        DataStep::FreshSnapshot
    ));
    assert_ne!(pane.channel_nonce(), nonce);
    mirror = TerminalMirror::new(pane.channel_nonce());
    assert!(pane.read_snapshot(&mut mirror).await?);
    until_text(&mut pane, &mut mirror, "pending-once").await?;
    for marker in ["first-once", "second-once", "pending-once"] {
        assert_eq!(mirror.viewport()?.matches(marker).count(), 1);
    }
    pane.close().await?;

    // Repeat during startup with only the first four snapshot bytes decoded.
    // Fresh recovery must abandon the partial Ghostty decoder as well.
    while sockets.try_recv().is_ok() {}
    let mut pane = PaneConnection::open(target(), &updates).await?;
    let mut partial = TerminalMirror::new(pane.channel_nonce());
    let snapshot = pane.next_chunk().await?.context("initial snapshot bytes")?;
    assert!(snapshot.starts_with(b"GHOST"));
    pane.accept_chunk(Ok(Some(snapshot.slice(..4))), &mut partial)
        .await?;
    assert!(!partial.is_ready());
    sockets
        .recv()
        .await
        .context("initial snapshot socket")?
        .abort();
    let interrupted = loop {
        match pane.next_chunk().await {
            Ok(Some(_)) => continue,
            value => break value,
        }
    };
    assert!(matches!(
        pane.accept_chunk(interrupted, &mut partial).await?,
        DataStep::FreshSnapshot
    ));
    let mut rebuilt = TerminalMirror::new(pane.channel_nonce());
    assert!(pane.read_snapshot(&mut rebuilt).await?);
    assert!(rebuilt.viewport()?.contains("pending-once"));
    pane.close().await?;
    Ok(())
}

#[tokio::test]
async fn forced_data_loss_resumes_or_rebuilds_the_workspace_pane() -> Result<()> {
    Box::pin(recover_workspace_pane(false)).await
}

#[tokio::test]
async fn remote_pane_reopens_after_a_failed_initial_upgrade_then_resumes() -> Result<()> {
    Box::pin(recover_workspace_pane(true)).await
}

async fn recover_workspace_pane(remote: bool) -> Result<()> {
    let Some(server) = start_server()? else {
        return Ok(());
    };
    server.rex(&[
        "new",
        "--shell=none",
        "resume",
        "--",
        "/bin/sh",
        "-c",
        "stty -echo; echo ready; exec /bin/cat",
    ])?;
    let directory = tempfile::tempdir()?;
    let socket = directory.path().join("relay.sock");
    let listener = UnixListener::bind(&socket)?;
    let (sender, receiver) = mpsc::unbounded_channel();
    let (_release, held) = tokio::sync::oneshot::channel();
    let proxy = tokio::spawn(relay(
        listener,
        server.socket.clone(),
        sender,
        remote.then_some((1, held)),
        remote.then_some(Duration::from_millis(2400)),
    ));
    let result = time::timeout(
        Duration::from_secs(15),
        Box::pin(exercise(&socket, receiver, remote)),
    )
    .await;
    proxy.abort();
    result?
}

#[tokio::test]
async fn split_pane_gets_its_snapshot_while_the_focused_stream_is_opening() -> Result<()> {
    let Some(server) = start_server()? else {
        return Ok(());
    };
    server.rex(&["new", "--shell=none", "splits", "--", "sleep", "120"])?;
    server.rex(&[
        "split",
        "-s",
        "splits",
        "--shell=none",
        "--",
        "sleep",
        "120",
    ])?;
    let directory = tempfile::tempdir()?;
    let socket = directory.path().join("relay.sock");
    let listener = UnixListener::bind(&socket)?;
    let (sender, mut data_sockets) = mpsc::unbounded_channel();
    let (release, held) = tokio::sync::oneshot::channel();
    let proxy = tokio::spawn(relay(
        listener,
        server.socket.clone(),
        sender,
        Some((1, held)),
        None,
    ));
    let result = time::timeout(Duration::from_secs(5), async {
        let (_worker, updates) = WorkspaceWorker::start(
            socket,
            None,
            true,
            WorkspaceLaunch {
                remote: true,
                ..Default::default()
            },
        )?;
        let WorkspaceUpdate::Connected { state, commands } = updates.recv().await? else {
            anyhow::bail!("workspace did not connect");
        };
        let view = state.view.as_ref().context("missing split session")?;
        let tab = &view.windows[0];
        let focus = tab
            .focused_block_id
            .as_ref()
            .context("missing focused pane")?;
        let sibling = tab
            .layers
            .iter()
            .flat_map(|layer| &layer.blocks)
            .find(|block| &block.block_id != focus)
            .context("missing split pane")?;
        data_sockets
            .recv()
            .await
            .context("missing focused pane prefetch")?;
        let focused = async {
            anyhow::Ok(
                commands
                    .open_terminal(view.session_id.clone(), focus.clone())
                    .await?,
            )
        };
        let other = async {
            let mut data = commands
                .open_terminal(view.session_id.clone(), sibling.block_id.clone())
                .await?;
            let mut mirror = TerminalMirror::new(data.channel_nonce());
            while !mirror.is_ready() {
                mirror.push(
                    &data
                        .next_chunk()
                        .await?
                        .context("missing split pane snapshot")?,
                )?;
            }
            let _ = release.send(());
            data.close().await?;
            commands
                .release_terminal(&view.session_id, &sibling.block_id)
                .await?;
            anyhow::Ok(())
        };
        let (mut first, ()) = tokio::try_join!(biased; focused, other)?;
        first.close().await?;
        commands.release_terminal(&view.session_id, focus).await?;
        anyhow::Ok(())
    })
    .await;
    proxy.abort();
    result?
}

#[tokio::test]
async fn shutdown_during_resume_releases_the_terminal_for_reopening() -> Result<()> {
    Box::pin(interrupted_resume(true)).await
}

#[tokio::test]
async fn fresh_snapshot_restores_the_active_search() -> Result<()> {
    Box::pin(interrupted_resume(false)).await
}

async fn interrupted_resume(shutdown: bool) -> Result<()> {
    let Some(server) = start_server()? else {
        return Ok(());
    };
    server.rex(&[
        "new",
        "--shell=none",
        "interrupted",
        "--",
        "/bin/sh",
        "-c",
        "echo first-marker; echo second-marker; exec sleep 30",
    ])?;
    let directory = tempfile::tempdir()?;
    let socket = directory.path().join("relay.sock");
    let listener = UnixListener::bind(&socket)?;
    let (sender, mut sockets) = mpsc::unbounded_channel();
    let (_release, held) = oneshot::channel();
    let proxy = tokio::spawn(relay(
        listener,
        server.socket.clone(),
        sender,
        Some((2, held)),
        None,
    ));
    let result = time::timeout(Duration::from_secs(10), async {
        let (_workspace, updates) =
            WorkspaceWorker::start(socket, None, false, WorkspaceLaunch::default())?;
        let WorkspaceUpdate::Connected { state, commands } = updates.recv().await? else {
            anyhow::bail!("workspace did not connect");
        };
        let view = state.view.as_ref().context("missing session")?;
        let session = view.session_id.clone();
        let block = view.windows[0]
            .focused_block_id
            .clone()
            .context("missing terminal")?;
        let (mut worker, inputs, mut frames) = Worker::start(
            PaneTarget::Workspace {
                connection: commands.clone(),
                session: session.clone(),
                block: block.clone(),
            },
            false,
        )?;
        inputs.send(Command::Find(Some("marker".into())))?;
        while !matches!(frames.recv().await?, Update::Frame(frame) if frame.find.count == 2) {}
        sockets.recv().await.context("initial data socket")?.abort();
        let resume = sockets.recv().await.context("resume attempt")?;
        if shutdown {
            worker.shutdown();
            let mut data = commands
                .open_terminal(session.clone(), block.clone())
                .await?;
            data.close().await?;
            commands.release_terminal(&session, &block).await?;
        } else {
            resume.abort();
            sockets.recv().await.context("replacement data socket")?;
            let Update::Frame(frame) = frames.recv().await? else {
                anyhow::bail!("missing replacement frame");
            };
            assert_eq!(frame.find.count, 2);
            let first = frame.find.selected.context("missing selected match")?;
            assert_eq!(frame.selected_text(first.0, first.1), "marker");
            inputs.send(Command::FindNext { previous: false })?;
            let Update::Frame(next) = frames.recv().await? else {
                anyhow::bail!("missing next match");
            };
            let second = next.find.selected.context("missing next match")?;
            assert_ne!(second, first);
            assert_eq!(next.selected_text(second.0, second.1), "marker");
        }
        tokio::task::spawn_blocking(move || worker.close()).await??;
        anyhow::Ok(())
    })
    .await;
    proxy.abort();
    result?
}
