//! Run with `cargo test --release --test workspace_open_bench -- --ignored --nocapture`.
//! Measures control handshake and fully populated workspace state on a delayed Unix relay.

mod common;

use anyhow::{Context, Result};
use common::Server;
use rex_client::workspace::Workspace;
use std::{io, path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    sync::mpsc,
    time::{Instant, sleep_until},
};

/// Delay each byte by the transit time. Further packets can be in flight while
/// an earlier packet is waiting, as on a real network connection.
async fn forward(
    mut source: impl AsyncRead + Unpin,
    mut destination: impl AsyncWrite + Unpin,
    delay: Duration,
) -> io::Result<()> {
    let (tx, mut rx) = mpsc::channel::<(Instant, Vec<u8>)>(64);
    let read = async move {
        let mut buffer = [0; 16_384];
        loop {
            let n = source.read(&mut buffer).await?;
            if n == 0
                || tx
                    .send((Instant::now() + delay, buffer[..n].to_vec()))
                    .await
                    .is_err()
            {
                return Ok(());
            }
        }
    };
    let write = async move {
        while let Some((at, bytes)) = rx.recv().await {
            sleep_until(at).await;
            destination.write_all(&bytes).await?;
        }
        destination.shutdown().await
    };
    tokio::try_join!(read, write)?;
    Ok(())
}

async fn relay(client: UnixStream, server_path: PathBuf) -> io::Result<()> {
    let server = UnixStream::connect(server_path).await?;
    let (from_client, to_client) = client.into_split();
    let (from_server, to_server) = server.into_split();
    let delay = Duration::from_millis(15);
    tokio::try_join!(
        forward(from_client, to_server, delay),
        forward(from_server, to_client, delay)
    )?;
    Ok(())
}

#[tokio::test]
#[ignore = "opt-in latency benchmark against an installed Rex server"]
async fn open_twelve_terminals_at_30ms_rtt() -> Result<()> {
    measure(1).await?;
    measure(12).await
}

async fn measure(sessions: usize) -> Result<()> {
    let server = Server::start()?;
    let mut created = Vec::new();
    for _ in 0..sessions {
        let reply: serde_json::Value = serde_json::from_str(&server.rex(&[
            "new",
            "--json",
            "--shell=none",
            "--",
            "sleep",
            "120",
        ])?)?;
        created.push(
            reply["session_id"]
                .as_str()
                .context("missing fixture session ID")?
                .to_owned(),
        );
    }
    let active = &created[0];
    for _ in sessions..12 {
        server.rex(&[
            "window",
            "new",
            "-s",
            active,
            "--focus=false",
            "--shell=none",
            "--",
            "sleep",
            "120",
        ])?;
    }
    let path = server.socket.with_file_name("delayed.sock");
    let listener = UnixListener::bind(&path)?;
    let real = server.socket.clone();
    let proxy = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(relay(stream, real.clone()));
        }
    });
    let mut samples = Vec::new();
    for _ in 0..5 {
        let start = Instant::now();
        let mut workspace = Workspace::open(&path, Some(active)).await?;
        samples.push(start.elapsed().as_secs_f64() * 1000.);
        let state = workspace.state();
        assert_eq!(state.sessions.len(), sessions);
        let mut count = 0;
        for block in created
            .iter()
            .filter_map(|id| state.session_view(id))
            .flat_map(|view| &view.windows)
            .flat_map(|tab| &tab.layers)
            .flat_map(|layer| &layer.blocks)
        {
            assert!(state.pane_cwd(block).is_some());
            assert_eq!(state.pane_program(block), Some("sleep"));
            count += 1;
        }
        assert_eq!(count, 12);
        workspace.close().await?;
    }
    proxy.abort();
    samples.sort_by(f64::total_cmp);
    println!(
        "12 terminals in {sessions} session(s) at 30 ms RTT, median {:.1} ms ({samples:.1?} ms)",
        samples[2]
    );
    Ok(())
}
