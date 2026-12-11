mod common;

use anyhow::{Context, Result, ensure};
use common::Server;
use rex_api::{
    ports::listening::{self, Reports},
    workspace::Workspace,
};
use std::time::Duration;
use tokio::{sync::watch, time::timeout};

#[tokio::test]
async fn live_listeners_follow_the_session_pane_and_disappear_on_close() -> Result<()> {
    let server = Server::start()?;
    let fixture = tempfile::tempdir()?;
    let marker = fixture.path().join("port");
    server.rex(&[
        "new",
        "--shell=none",
        "listeners",
        "--",
        "python3",
        "-c",
        "import pathlib,socket,sys\ns = socket.socket()\ns.bind(('127.0.0.1', 0))\ns.listen()\npathlib.Path(sys.argv[1]).write_text(str(s.getsockname()[1]))\nsys.stdin.readline()\ns.close()\nsys.stdin.readline()",
        marker.to_str().context("listener port marker path")?,
    ])?;
    let mut workspace = Workspace::open(&server.socket, None).await?;
    if workspace.state().server.api_revision < listening::MIN_REVISION {
        workspace.close().await?;
        return Ok(());
    }
    let view = workspace
        .state()
        .view
        .as_ref()
        .context("missing listener session")?;
    let session = view.session_id.clone();
    let block = view
        .windows
        .first()
        .and_then(|tab| tab.focused_block_id.clone())
        .context("missing listener pane")?;
    let address = timeout(Duration::from_secs(4), async move {
        loop {
            if let Ok(port) = std::fs::read_to_string(&marker)
                && port.parse::<u16>().is_ok()
            {
                return format!("127.0.0.1:{port}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    let (targets, sources) = watch::channel(vec![block.clone()]);
    let (updates, mut reports) = watch::channel(Reports::new());
    let socket = server.socket.clone();
    let watched_session = session.clone();
    let following =
        tokio::spawn(
            async move { listening::watch(&socket, &watched_session, sources, updates).await },
        );
    {
        let reported = timeout(
            Duration::from_secs(6),
            reports.wait_for(|reports| {
                reports.get(&block).is_some_and(|item| {
                    item.ports.iter().any(|port| port.bind_address() == address)
                })
            }),
        )
        .await??;
        ensure!(
            reported[&block].ports.iter().any(|port| {
                port.bind_address() == address && port.process.as_deref() == Some("python3")
            }),
            "Rex did not identify the listener process"
        );
    }
    server.rex(&["send", "-s", &session, "-b", &block, "stop\n"])?;
    let _ = timeout(
        Duration::from_secs(10),
        reports.wait_for(|reports| {
            reports
                .get(&block)
                .is_some_and(|item| item.ports.is_empty())
        }),
    )
    .await??;
    targets.send(Vec::new())?;
    let _ = timeout(Duration::from_secs(2), reports.wait_for(Reports::is_empty)).await??;

    drop(targets);
    timeout(Duration::from_secs(2), following).await???;
    workspace.close().await?;
    Ok(())
}
