use super::*;
use crate::config::custom_actions::Shell;
use crate::workspace::workspace_worker::{
    WorkspaceCommands, WorkspaceLaunch, WorkspaceUpdate, WorkspaceWorker, test_server::Server,
};
use rex_api::workspace::{FocusTarget, WorkspaceAction};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{UnixListener, UnixStream},
    sync::oneshot,
    task::AbortHandle,
    time,
};

struct HeldDownload {
    resume: oneshot::Sender<()>,
    disconnected: oneshot::Receiver<()>,
}

async fn relay_socket(
    mut client: UnixStream,
    upstream: PathBuf,
    downloads: mpsc::UnboundedSender<HeldDownload>,
) -> Result<()> {
    let mut header = Vec::new();
    while !header.ends_with(b"\r\n\r\n") {
        header.push(client.read_u8().await?);
    }
    if std::str::from_utf8(&header)?.contains("rex.data.bytes.v1") {
        let (resume, released) = oneshot::channel();
        let (closed, disconnected) = oneshot::channel();
        downloads.send(HeldDownload {
            resume,
            disconnected,
        })?;
        tokio::select! {
            release = released => release?,
            _ = client.read_u8() => {
                let _ = closed.send(());
                return Ok(());
            }
        }
    }
    let mut server = UnixStream::connect(upstream).await?;
    server.write_all(&header).await?;
    copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}

async fn relay(
    listener: UnixListener,
    upstream: PathBuf,
    downloads: mpsc::UnboundedSender<HeldDownload>,
    first_socket: oneshot::Sender<AbortHandle>,
) -> Result<()> {
    let mut connections = JoinSet::new();
    let mut first_socket = Some(first_socket);
    loop {
        tokio::select! {
            incoming = listener.accept() => {
                let (client, _) = incoming?;
                let handle = connections.spawn(relay_socket(
                    client, upstream.clone(), downloads.clone()
                ));
                if let Some(first) = first_socket.take() {
                    let _ = first.send(handle);
                }
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => (),
        }
    }
}

fn target(command: &str) -> [String; 6] {
    [
        "/bin/bash",
        "--noprofile",
        "--norc",
        "-c",
        r#"while IFS= read -er -p "draft> " line; do printf 'SUBMITTED %s\n' "$line"; done"#,
        command,
    ]
    .map(str::to_owned)
}

async fn next_update<T>(
    updates: &async_channel::Receiver<WorkspaceUpdate>,
    select: impl Fn(WorkspaceUpdate) -> Option<T>,
) -> Result<T> {
    time::timeout(Duration::from_secs(8), async {
        loop {
            if let Some(value) = select(updates.recv().await?) {
                return Ok(value);
            }
        }
    })
    .await
    .context("No matching workspace update")?
}

async fn connected(
    updates: &async_channel::Receiver<WorkspaceUpdate>,
) -> Result<(Arc<WorkspaceState>, WorkspaceCommands)> {
    next_update(updates, |update| match update {
        WorkspaceUpdate::Connected { state, commands } => Some((state, commands)),
        _ => None,
    })
    .await
}

async fn held_download(
    downloads: &mut mpsc::UnboundedReceiver<HeldDownload>,
) -> Result<HeldDownload> {
    time::timeout(Duration::from_secs(8), downloads.recv())
        .await?
        .context("Remote output download did not start")
}

async fn capture(
    commands: &WorkspaceCommands,
    target: &ActionPane,
    policy: Target,
    text: &str,
    marker: &Path,
) -> Result<()> {
    commands.run_custom_action(Run {
        spec: Spec {
            id: "test-capture".into(),
            title: "Test capture".into(),
            shell: Shell::None,
            placement: Placement::Tab,
            command: [
                "/bin/sh",
                "-c",
                r#"printf '%s' "$1" > "$REXORZ_OUTPUT_FILE" && printf '%s' "$REXORZ_OUTPUT_FILE" > "$2""#,
                "capture",
                text,
                marker.to_str().context("Marker path")?,
            ].map(str::to_owned).to_vec(),
            target: policy,
            capture: Capture::OutputFile,
            submit: true,
            ..Spec::default()
        },
        session: target.session.clone(),
        window: target.window.clone(),
        prior: target.block.clone(),
        host: "Remote fixture".into(),
        remote: true,
    }).await?;
    Ok(())
}

async fn wait_until(check: impl Fn() -> Result<bool>) -> Result<()> {
    time::timeout(Duration::from_secs(6), async {
        while !check()? {
            time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    })
    .await
    .context("Custom action condition did not settle")?
}

fn screen(server: &Server, target: &ActionPane) -> Result<String> {
    server.rex(&[
        "capture",
        "-s",
        &target.session,
        "-b",
        &target.block,
        "--trim",
    ])
}

#[tokio::test]
async fn remote_file_capture_yields_to_commands_and_uses_only_its_live_connection() -> Result<()> {
    let server = Server::start()?;
    let command = target("prior");
    let mut args = vec!["new", "--json", "--shell=none", "Custom capture", "--"];
    args.extend(command.iter().map(String::as_str));
    let created: serde_json::Value = serde_json::from_str(&server.rex(&args)?)?;
    let session = created["session_id"].as_str().context("Session ID")?;
    let prior = ActionPane {
        session: session.into(),
        window: created["initial_windows"][0]["window_id"]
            .as_str()
            .context("Window ID")?
            .into(),
        block: created["initial_windows"][0]["block_ids"][0]
            .as_str()
            .context("Pane ID")?
            .into(),
    };
    let created: serde_json::Value = serde_json::from_str(
        &server.rex(&[
            "api",
            "call",
            "-s",
            session,
            "session.new_window",
            &json!({"layout":{"block":{"flavor":SHELL_FLAVOR, "options":{
                "shell":"none","command":target("active")
            }}}})
            .to_string(),
        ])?,
    )?;
    let other = ActionPane {
        session: session.into(),
        window: created["window_id"]
            .as_str()
            .context("Other window ID")?
            .into(),
        block: created["block_ids"][0]
            .as_str()
            .context("Other pane ID")?
            .into(),
    };
    wait_until(|| Ok(screen(&server, &other)?.contains("draft>"))).await?;

    let fixture = tempfile::tempdir()?;
    let socket = fixture.path().join("proxy.sock");
    let listener = UnixListener::bind(&socket)?;
    let (download_events, mut downloads) = mpsc::unbounded_channel();
    let (first_socket, workspace_socket) = oneshot::channel();
    let mut proxy = JoinSet::new();
    proxy.spawn(relay(
        listener,
        server.socket.clone(),
        download_events,
        first_socket,
    ));
    let (_worker, updates) = WorkspaceWorker::start(
        socket,
        Some(session.into()),
        false,
        WorkspaceLaunch::default(),
    )?;
    let (_, commands) = connected(&updates).await?;
    let workspace_socket = workspace_socket.await?;

    let marker = fixture.path().join("active-output");
    capture(&commands, &prior, Target::Active, "active-output", &marker).await?;
    let held = held_download(&mut downloads).await?;
    let output = PathBuf::from(std::fs::read_to_string(&marker)?);
    assert!(output.is_file());
    commands.select_focus(session.into(), FocusTarget::Pane(other.block.clone()), 123)?;
    next_update(&updates, |update| match update {
        WorkspaceUpdate::FocusSettled { request: 123 } => Some(()),
        _ => None,
    })
    .await?;
    assert!(!screen(&server, &other)?.contains("active-output"));
    held.resume
        .send(())
        .map_err(|()| anyhow::anyhow!("Download stopped early"))?;
    let delivered = next_update(&updates, |update| match update {
        WorkspaceUpdate::CustomActionDelivered(block) => Some(Ok(block)),
        WorkspaceUpdate::Error(error) => Some(Err(anyhow::anyhow!(error))),
        _ => None,
    })
    .await??;
    assert_eq!(delivered, other.block);
    wait_until(|| Ok(screen(&server, &other)?.contains("SUBMITTED active-output"))).await?;
    assert!(!screen(&server, &prior)?.contains("active-output"));
    wait_until(|| Ok(!output.exists())).await?;

    let marker = fixture.path().join("closed-target-output");
    capture(
        &commands,
        &prior,
        Target::Prior,
        "closed-target-output",
        &marker,
    )
    .await?;
    let held = held_download(&mut downloads).await?;
    let output = PathBuf::from(std::fs::read_to_string(&marker)?);
    commands.send(WorkspaceAction::CloseBlock(prior.block.clone()))?;
    next_update(&updates, |update| match update {
        WorkspaceUpdate::Snapshot(state)
            if state
                .view
                .as_ref()
                .is_some_and(|view| !contains(view, &prior.block)) =>
        {
            Some(())
        }
        _ => None,
    })
    .await?;
    held.resume
        .send(())
        .map_err(|()| anyhow::anyhow!("Download stopped early"))?;
    next_update(&updates, |update| match update {
        WorkspaceUpdate::Error(error) if error.contains("target terminal was closed") => Some(()),
        _ => None,
    })
    .await?;
    assert!(!screen(&server, &other)?.contains("closed-target-output"));
    wait_until(|| Ok(!output.exists())).await?;

    let marker = fixture.path().join("retired-output");
    capture(&commands, &other, Target::Prior, "retired-output", &marker).await?;
    let held = held_download(&mut downloads).await?;
    workspace_socket.abort();
    time::timeout(Duration::from_secs(8), commands.closed()).await?;
    time::timeout(Duration::from_secs(8), held.disconnected).await??;
    let (reopened, new_commands) = connected(&updates).await?;
    assert_eq!(
        reopened
            .view
            .as_ref()
            .context("Restored session")?
            .session_id,
        session
    );
    assert!(held.resume.send(()).is_err());
    new_commands.send(WorkspaceAction::Refresh)?;
    assert!(!screen(&server, &other)?.contains("retired-output"));
    Ok(())
}
