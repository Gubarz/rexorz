mod common;

use anyhow::{Context, Result, ensure};
use common::Server;
use rex_api::files;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, copy_bidirectional},
    net::{UnixListener, UnixStream},
    sync::oneshot,
    task::AbortHandle,
};

async fn wait_for(path: &Path) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(5);
    while !path.exists() {
        ensure!(Instant::now() < end, "{} was not created", path.display());
        tokio::time::sleep(Duration::from_millis(20)).await
    }
    Ok(())
}

#[tokio::test]
async fn selected_terminal_lists_enters_and_transfers_real_files() -> Result<()> {
    let server = Server::start()?;
    let dir = tempfile::tempdir()?;
    let root = dir.path();
    let selected = "space ' quote $(touch UNEXPECTED) `touch UNEXPECTED2`";
    fs::create_dir(root.join(selected))?;
    let contents: Vec<u8> = (0..165_000).map(|n| (n % 251) as u8).collect();
    fs::write(root.join("named ' binary"), &contents)?;
    fs::write(root.join("empty file"), [])?;
    let created: Value = serde_json::from_str(&server.rex(&[
        "new",
        "--json",
        "--cwd",
        root.to_str().unwrap(),
        "--shell=none",
        "--",
        "/bin/sh",
    ])?)?;
    let sid = created["session_id"].as_str().context("session ID")?;
    let bid = created["initial_windows"][0]["block_ids"][0]
        .as_str()
        .context("block ID")?;
    let socket = &server.socket;
    let send = |text: &str| {
        server.rex(&[
            "api",
            "call",
            "-s",
            sid,
            "com.superlogical.terminal.write",
            &serde_json::json!({"block_id":bid,"args":{"data":text}}).to_string(),
        ])
    };
    let view = files::list(socket, sid, bid, "", "", true).await?;
    assert_eq!(view.path, root.to_str().unwrap());
    assert!(
        view.entries.iter().any(|e| e.name == selected
            && e.directory
            && Path::new(&e.path) == root.join(selected))
    );
    assert!(
        view.entries
            .iter()
            .any(|e| e.name == "named ' binary" && !e.directory)
    );
    let directories = files::list(socket, sid, bid, "", "space", false).await?;
    assert_eq!(directories.entries.len(), 1);
    assert!(
        files::list(socket, sid, bid, "nonexistent", "", false)
            .await
            .is_err()
    );
    send("printf '%s' ")?;
    files::insert_path(socket, sid, bid, selected).await?;
    send(" > inserted.tmp && mv inserted.tmp inserted.txt\n")?;
    wait_for(&root.join("inserted.txt")).await?;
    assert_eq!(
        fs::read_to_string(root.join("inserted.txt"))?,
        selected,
        "{}",
        server.rex(&["capture", "--trim", "-s", sid])?
    );
    assert!(!root.join("UNEXPECTED").exists() && !root.join("UNEXPECTED2").exists());
    files::change_directory(socket, sid, bid, selected).await?;
    send("pwd > actual-directory.tmp && mv actual-directory.tmp actual-directory\n")?;
    wait_for(&root.join(selected).join("actual-directory")).await?;
    assert_eq!(
        fs::read_to_string(root.join(selected).join("actual-directory"))?.trim_end(),
        root.join(selected).to_str().unwrap()
    );
    send("printf '\\033]7;file:///verified\\007'\n")?;
    let end = Instant::now() + Duration::from_secs(3);
    while files::pwd(socket, sid, bid).await?.as_deref() != Some("file:///verified") {
        ensure!(
            Instant::now() < end,
            "terminal did not report OSC 7 working directory"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let destination = root.join("preview");
    files::download(socket, sid, bid, "../named ' binary", &destination).await?;
    assert_eq!(fs::read(&destination)?, contents);
    assert!(
        files::download_limited(socket, sid, bid, "../named ' binary", &destination, 32)
            .await
            .unwrap_err()
            .to_string()
            .contains("too large")
    );
    assert_eq!(fs::read(&destination)?, contents);
    assert!(
        files::download(socket, sid, bid, "missing", &destination)
            .await
            .is_err()
    );
    assert_eq!(fs::read(&destination)?, contents);
    files::download(socket, sid, bid, "../empty file", &destination).await?;
    assert!(fs::read(&destination)?.is_empty());

    let saved = root.join("saved");
    let mut received = Vec::new();
    let (_cancel, cancelled) = oneshot::channel();
    files::download_new_file(
        socket,
        sid,
        bid,
        "../named ' binary",
        &saved,
        cancelled,
        |progress| received.push(progress.received),
    )
    .await?;
    assert_eq!(fs::read(&saved)?, contents);
    assert_eq!(received.last(), Some(&(contents.len() as u64)));
    assert!(received.windows(2).all(|pair| pair[0] < pair[1]));

    let collision = root.join("created-during-download");
    let (_cancel, cancelled) = oneshot::channel();
    let result = files::download_new_file(
        socket,
        sid,
        bid,
        "../named ' binary",
        &collision,
        cancelled,
        |progress| {
            if progress.received == 0 {
                fs::write(&collision, b"existing file").unwrap();
            }
        },
    )
    .await;
    assert_eq!(
        result.unwrap_err().io_kind(),
        Some(std::io::ErrorKind::AlreadyExists)
    );
    assert_eq!(fs::read(&collision)?, b"existing file");

    let partial = root.join("cancelled");
    let before = fs::read_dir(root)?.count();
    let (cancel, cancelled) = oneshot::channel();
    let mut cancel = Some(cancel);
    let result = files::download_new_file(
        socket,
        sid,
        bid,
        "../named ' binary",
        &partial,
        cancelled,
        |progress| {
            if progress.received > 0
                && let Some(cancel) = cancel.take()
            {
                let _ = cancel.send(());
            }
        },
    )
    .await;
    assert!(matches!(
        result.unwrap_err().without_context(),
        rex_api::ApiError::DownloadCancelled
    ));
    assert!(!partial.exists());
    assert_eq!(fs::read_dir(root)?.count(), before);
    interrupted_download(root, socket, sid, bid).await?;

    send("printf '%s\\n' ")?;
    let mut uploads = vec![root.join("named ' binary"), root.join("empty file")];
    for index in 2..10 {
        let path = root.join(format!("batch-{index}"));
        fs::write(&path, index.to_string())?;
        uploads.push(path);
    }
    files::upload(socket, sid, bid, &uploads).await?;
    send(" > received-paths.tmp && mv received-paths.tmp received-paths\n")?;
    let received = root.join(selected).join("received-paths");
    wait_for(&received).await?;
    let paths = fs::read_to_string(received)?;
    let paths: Vec<_> = paths.lines().collect();
    assert_eq!(
        paths.len(),
        uploads.len(),
        "{}",
        server.rex(&["capture", "--trim", "-s", sid])?
    );
    for (source, received) in uploads.iter().zip(paths) {
        assert_eq!(
            fs::read(root.join(selected).join(received))?,
            fs::read(source)?
        );
    }
    send("cat ")?;
    files::upload_bytes(socket, sid, bid, "clipboard.png", contents.clone()).await?;
    send(" > copy.tmp && mv copy.tmp clipboard-result\n")?;
    let result = root.join(selected).join("clipboard-result");
    wait_for(&result).await?;
    assert_eq!(fs::read(result)?, contents);
    let mut draft = String::from("cat > composed-attachments");
    let mut attachments = vec![root.join("named ' binary"), root.join("batch-2")];
    files::send_composed(socket, sid, bid, &mut draft, &mut attachments, 2).await?;
    assert!(draft.is_empty() && attachments.is_empty());
    let expected = [contents.as_slice(), b"2"].concat();
    let composed = root.join(selected).join("composed-attachments");
    let deadline = Instant::now() + Duration::from_secs(3);
    while fs::read(&composed).ok().as_ref() != Some(&expected) {
        ensure!(
            Instant::now() < deadline,
            "Composed attachments were not received in order"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let version: Value = serde_json::from_str(&server.rex(&["api", "call", "server.version"])?)?;
    if version["api_revision"]
        .as_u64()
        .is_some_and(|rev| rev >= 49)
    {
        let folder = root.join("folder with space");
        fs::create_dir(&folder)?;
        fs::write(folder.join("nested.txt"), b"from folder")?;
        send("set -- ")?;
        files::drop_items(socket, sid, bid, &[folder], None, 2, |_, _| {}).await?;
        files::send_composed(
            socket,
            sid,
            bid,
            &mut r#"; cat "$1/nested.txt" > composed.tmp && mv composed.tmp composed"#.to_owned(),
            &mut vec![],
            1,
        )
        .await?;
        let output = root.join(selected).join("composed");
        wait_for(&output).await?;
        assert_eq!(fs::read(&output)?, b"from folder");
    }
    assert!(
        files::upload(socket, sid, bid, &[root.join("missing")])
            .await
            .is_err()
    );
    Ok(())
}

async fn interrupted_download(
    root: &Path,
    socket: &Path,
    session: &str,
    block: &str,
) -> Result<()> {
    let relay_path = root.join("file-relay.sock");
    let listener = UnixListener::bind(&relay_path)?;
    let (opened, mut data) = oneshot::channel();
    let relay = tokio::spawn(relay_file_connections(listener, socket.to_owned(), opened));
    fs::File::create(root.join("interrupted-source"))?.set_len(8 * 1024 * 1024)?;
    let destination = root.join("interrupted");
    let before = fs::read_dir(root)?.count();
    let (_cancel, cancelled) = oneshot::channel();
    let mut interrupted = false;
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        files::download_new_file(
            &relay_path,
            session,
            block,
            "../interrupted-source",
            &destination,
            cancelled,
            |progress| {
                if progress.received > 0
                    && let Ok(connection) = data.try_recv()
                {
                    connection.abort();
                    interrupted = true;
                }
            },
        ),
    )
    .await;
    relay.abort();
    let _ = relay.await;
    let error = result?
        .err()
        .context("Interrupted download unexpectedly succeeded")?;
    assert!(interrupted);
    assert!(!matches!(
        error.without_context(),
        rex_api::ApiError::DownloadCancelled
    ));
    assert!(!destination.exists());
    assert_eq!(fs::read_dir(root)?.count(), before);
    Ok(())
}

async fn relay_file_connections(
    listener: UnixListener,
    upstream: PathBuf,
    data: oneshot::Sender<AbortHandle>,
) -> Result<()> {
    let mut data = Some(data);
    loop {
        let (client, _) = listener.accept().await?;
        let mut client = BufReader::new(client);
        let mut request = Vec::new();
        client.read_until(b'\n', &mut request).await?;
        let mut peer = UnixStream::connect(&upstream).await?;
        peer.write_all(&request).await?;
        let relay = tokio::spawn(async move { copy_bidirectional(&mut client, &mut peer).await });
        if request.starts_with(b"GET /api/data ")
            && let Some(data) = data.take()
        {
            let _ = data.send(relay.abort_handle());
        }
    }
}
