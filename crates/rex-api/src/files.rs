//! File and path operations on the machine that runs the selected terminal.
//! The ticket-issuing control connection remains attached until its data streams finish.
use crate::connection::{
    Input, Socket, control_socket_with_revision, data_handshake, request_with_events, revision,
    ticket_hello,
};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    sync::oneshot,
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(30);
const PROTOCOL: &str = "rex.data.bytes.v1";

struct Files<'a> {
    control: Socket,
    revision: u64,
    session: &'a str,
    block: &'a str,
}

impl<'a> Files<'a> {
    async fn open(socket: &Path, session: &'a str, block: &'a str) -> Result<Self> {
        let (mut control, revision) = timeout(
            WAIT,
            control_socket_with_revision(socket, "cli", "rexorz-files"),
        )
        .await??;
        timeout(
            WAIT,
            request_with_events(
                &mut control,
                "attach",
                "session.attach",
                json!({"session_id":session}),
                |_| {},
            ),
        )
        .await??;
        Ok(Self {
            control,
            revision,
            session,
            block,
        })
    }

    async fn method(&mut self, name: &str, args: Value) -> Result<Value> {
        let mut payload = json!({"session_id":self.session,"block_id":self.block,"args":args});
        revision::prepare(self.revision, name, &mut payload)?;
        Ok(timeout(
            WAIT,
            request_with_events(&mut self.control, "file", name, payload, |_| {}),
        )
        .await??
        .1)
    }

    async fn input(&mut self, input: Input) -> Result<()> {
        let (method, payload) = input.into_request(self.session, self.block)?;
        timeout(
            WAIT,
            request_with_events(&mut self.control, "path", method, payload, |_| {}),
        )
        .await??;
        Ok(())
    }
}

#[derive(Debug)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub directory: bool,
    pub symlink: bool,
}

#[derive(Debug)]
pub struct Directory {
    pub path: String,
    pub home: String,
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

#[derive(Deserialize)]
struct WireEntry {
    name: String,
    #[serde(default)]
    file: bool,
    #[serde(default)]
    symlink: bool,
}

#[derive(Deserialize)]
struct Listing {
    path: String,
    home: String,
    status: String,
    entries: Option<Vec<WireEntry>>,
    truncated: bool,
}

pub async fn list(
    socket: &Path,
    session: &str,
    block: &str,
    dir: &str,
    prefix: &str,
    include_files: bool,
) -> Result<Directory> {
    let mut args = json!({"path":dir,"prefix":prefix});
    if include_files {
        args["files"] = true.into();
    }
    list_entries(socket, session, block, args).await
}

pub async fn list_directories(
    socket: &Path,
    session: &str,
    block: &str,
    dir: &str,
    limit: usize,
) -> Result<Directory> {
    list_entries(socket, session, block, json!({"path":dir,"limit":limit})).await
}

async fn list_entries(socket: &Path, session: &str, block: &str, args: Value) -> Result<Directory> {
    let mut files = Files::open(socket, session, block).await?;
    let result = files
        .method("com.superlogical.terminal.list_dir", args)
        .await?;
    let listing: Listing = serde_json::from_value(result)?;
    ensure!(
        listing.status == "ok",
        "Cannot list {} ({})",
        listing.path,
        listing.status
    );
    let windows =
        listing.path.starts_with("\\\\") || listing.path.as_bytes().get(1..3) == Some(b":\\");
    let sep = if windows { '\\' } else { '/' };
    let mut entries = Vec::new();
    for entry in listing.entries.unwrap_or_default() {
        ensure!(
            !entry.name.is_empty()
                && !entry.name.contains(sep)
                && entry.name != "."
                && entry.name != "..",
            "Invalid directory entry from Rex"
        );
        let mut path = listing.path.clone();
        if !path.ends_with(sep) {
            path.push(sep)
        }
        path.push_str(&entry.name);
        entries.push(Entry {
            name: entry.name,
            path,
            directory: !entry.file,
            symlink: entry.symlink,
        });
    }
    entries.sort_by(|a, b| {
        b.directory
            .cmp(&a.directory)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(Directory {
        path: listing.path,
        home: listing.home,
        entries,
        truncated: listing.truncated,
    })
}

pub async fn pwd(socket: &Path, session: &str, block: &str) -> Result<Option<String>> {
    let mut files = Files::open(socket, session, block).await?;
    let result = files
        .method("com.superlogical.terminal.pwd", json!({}))
        .await?;
    Ok(result["pwd"].as_str().map(str::to_owned))
}

pub struct TerminalPath {
    pub index: usize,
    pub path: String,
    pub directory: bool,
}

pub(crate) fn windows_drive_path(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

pub(crate) fn windows_path(path: &str) -> bool {
    path.starts_with(r"\\") || windows_drive_path(path)
}

pub async fn resolve_terminal_path(
    socket: &Path,
    session: &str,
    block: &str,
    paths: &[&str],
    validate_process: impl FnOnce(&Value) -> Result<()>,
) -> Result<TerminalPath> {
    let mut files = Files::open(socket, session, block).await?;
    let process = files
        .method("com.superlogical.terminal.process", json!({}))
        .await?;
    validate_process(&process)?;
    // Older Windows servers require a native drive prefix. A POSIX host can
    // have an actual directory named C:, so use the terminal's own home path.
    let legacy_windows = files.revision <= 24 && process["home"].as_str().is_some_and(windows_path);
    for (index, &path) in paths.iter().enumerate() {
        let path = path
            .strip_prefix('/')
            .filter(|p| legacy_windows && windows_drive_path(p))
            .unwrap_or(path);
        let result = files
            .method(
                "com.superlogical.terminal.list_dir",
                json!({"path":path,"limit":1}),
            )
            .await?;
        if let (Some(status @ ("ok" | "not_dir")), Some(path)) =
            (result["status"].as_str(), result["path"].as_str())
        {
            ensure!(
                !path.is_empty() && !path.chars().any(char::is_control),
                "Invalid file path from Rex"
            );
            return Ok(TerminalPath {
                index,
                path: path.to_owned(),
                directory: status == "ok",
            });
        }
    }
    bail!("File or folder not found on the terminal’s host")
}

async fn bytes(socket: &Path, ticket: &Value) -> Result<Socket> {
    let (data, _) = data_handshake(socket, PROTOCOL, ticket_hello(ticket)?).await?;
    Ok(data)
}

// rex.data.bytes.v1 carries raw bytes in binary frames. An empty binary
// frame ends one direction, and a normal WebSocket close acknowledges success.
async fn send_file(
    socket: PathBuf,
    ticket: Value,
    mut file: impl AsyncRead + Unpin,
    expected: u64,
) -> Result<()> {
    let data = timeout(WAIT, bytes(&socket, &ticket)).await??;
    let (mut tx, mut rx) = data.split();
    let write = async move {
        let mut buffer = vec![0; 65536];
        let mut total = 0u64;
        loop {
            let n = file.read(&mut buffer).await?;
            if n == 0 {
                break;
            }
            total += n as u64;
            ensure!(total <= expected, "The file grew during upload");
            timeout(WAIT, tx.send(Message::Binary(buffer[..n].to_vec().into()))).await??;
        }
        ensure!(total == expected, "The file shrank during upload");
        timeout(WAIT, tx.send(Message::Binary(Vec::new().into()))).await??;
        Ok::<_, anyhow::Error>(tx)
    };
    let acknowledge = async {
        loop {
            if upload_ack(rx.next().await.transpose()?)? {
                return Ok::<_, anyhow::Error>(());
            }
        }
    };
    tokio::pin!(write, acknowledge);
    tokio::select! {
        sent = &mut write => {
            let mut data = sent?.reunite(rx).map_err(|_| anyhow::anyhow!("upload socket split mismatch"))?;
            timeout(WAIT, async {
                loop {
                    match data.next().await.transpose()? {
                        Some(Message::Ping(_)) => data.flush().await?,
                        message => {
                            if upload_ack(message)? {
                                return Ok::<_, anyhow::Error>(());
                            }
                        }
                    }
                }
            }).await.context("Timed out waiting for Rex to confirm the upload")??;
        }
        accepted = &mut acknowledge => {
            accepted?;
            let _ = write.await?;
        }
    }
    Ok(())
}

fn upload_ack(message: Option<Message>) -> Result<bool> {
    match message {
        Some(Message::Close(Some(frame))) if u16::from(frame.code) == 1000 => Ok(true),
        Some(Message::Close(frame)) => bail!("Rex rejected the upload: {frame:?}"),
        Some(Message::Ping(_) | Message::Pong(_)) => Ok(false),
        Some(Message::Binary(b)) if b.is_empty() => Ok(false),
        Some(_) => bail!("Unexpected message from Rex during upload"),
        None => bail!("Rex closed the upload without confirming it"),
    }
}

pub async fn upload(socket: &Path, session: &str, block: &str, paths: &[PathBuf]) -> Result<()> {
    ensure!(!paths.is_empty(), "Choose a file to upload");
    // Open all user selections before creating any server reservations.
    let mut inputs = Vec::with_capacity(paths.len());
    for path in paths {
        let mut options = tokio::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32);
        #[cfg(windows)]
        {
            let metadata = tokio::fs::metadata(path).await?;
            ensure!(
                metadata.is_file(),
                "Choose a regular file: {}",
                path.display()
            );
        }
        let file = options
            .open(path)
            .await
            .with_context(|| format!("Opening {}", path.display()))?;
        let metadata = file.metadata().await?;
        ensure!(
            metadata.is_file(),
            "Choose a regular file: {}",
            path.display()
        );
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("Rex filenames must be UTF-8")?
            .to_owned();
        inputs.push((name, file, metadata.len()));
    }
    upload_inputs(socket, session, block, inputs).await
}

/// Stage an in-memory file on the terminal's host and insert its path in the pane.
pub async fn upload_bytes(
    socket: &Path,
    session: &str,
    block: &str,
    name: &str,
    bytes: Vec<u8>,
) -> Result<()> {
    ensure!(
        Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name)
            && !name.chars().any(char::is_control),
        "Expected a filename for the upload"
    );
    let len = bytes.len() as u64;
    upload_inputs(
        socket,
        session,
        block,
        vec![(name.to_owned(), std::io::Cursor::new(bytes), len)],
    )
    .await
}

async fn upload_inputs<R: AsyncRead + Unpin + Send + 'static>(
    socket: &Path,
    session: &str,
    block: &str,
    inputs: Vec<(String, R, u64)>,
) -> Result<()> {
    let count = inputs.len();
    let mut files = Files::open(socket, session, block).await?;
    let batch = Uuid::new_v4().to_string();
    let mut tasks = tokio::task::JoinSet::new();
    for (index, (name, file, len)) in inputs.into_iter().enumerate() {
        if tasks.len() >= 8
            && let Some(done) = tasks.join_next().await
        {
            done??;
        }
        let mut args = json!({"ref":format!("upload:{}",Uuid::new_v4()),"name":name,"size":len});
        if count > 1 {
            args["batch"] = json!(batch);
            args["index"] = json!(index);
            args["count"] = json!(count);
        }
        let result = files
            .method("com.superlogical.terminal.upload_begin", args)
            .await?;
        tasks.spawn(send_file(
            socket.to_owned(),
            result["ticket"].clone(),
            file,
            len,
        ));
    }
    while let Some(done) = tasks.join_next().await {
        done??;
    }
    Ok(())
}

pub async fn download(
    socket: &Path,
    session: &str,
    block: &str,
    remote_path: &str,
    destination: &Path,
) -> Result<()> {
    download_limited(socket, session, block, remote_path, destination, u64::MAX).await
}

/// Abort a preview download before writing more than the permitted number of bytes.
/// The size in the Rex ticket is advisory because the remote file can change.
pub async fn download_limited(
    socket: &Path,
    session: &str,
    block: &str,
    remote_path: &str,
    destination: &Path,
    limit: u64,
) -> Result<()> {
    let (temp, mut output) = download_output(destination).await?;
    receive_file(
        socket,
        session,
        block,
        remote_path,
        &mut output,
        limit,
        |_| {},
    )
    .await?;
    drop(output);
    let destination = destination.to_owned();
    tokio::task::spawn_blocking(move || temp.persist(destination)).await??;
    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
pub struct DownloadProgress {
    pub received: u64,
    pub expected: Option<u64>,
}

#[derive(Debug)]
pub struct DownloadCancelled;

impl fmt::Display for DownloadCancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Download cancelled")
    }
}

impl std::error::Error for DownloadCancelled {}

/// Save a terminal's file to a new local path. Sending or dropping the cancellation
/// sender cancels receipt. Once publication starts, the result reports its outcome.
pub async fn download_new_file(
    socket: &Path,
    session: &str,
    block: &str,
    remote_path: &str,
    destination: &Path,
    mut cancelled: oneshot::Receiver<()>,
    report: impl FnMut(DownloadProgress),
) -> Result<()> {
    check_download_cancelled(&mut cancelled)?;
    match tokio::fs::symlink_metadata(destination).await {
        Ok(_) => bail!("File already exists: {}", destination.display()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let (temp, mut output) = download_output(destination).await?;
    let destination = destination.to_owned();
    let receive = async move {
        receive_file(
            socket,
            session,
            block,
            remote_path,
            &mut output,
            u64::MAX,
            report,
        )
        .await
    };
    receive_and_publish(receive, temp, cancelled, move |temp| {
        publish_new_file(temp, &destination)
    })
    .await
}

fn check_download_cancelled(cancelled: &mut oneshot::Receiver<()>) -> Result<()> {
    if !matches!(
        cancelled.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ) {
        return Err(DownloadCancelled.into());
    }
    Ok(())
}

async fn receive_and_publish(
    receive: impl Future<Output = Result<()>>,
    temp: tempfile::NamedTempFile,
    mut cancelled: oneshot::Receiver<()>,
    publish: impl FnOnce(tempfile::NamedTempFile) -> Result<()> + Send + 'static,
) -> Result<()> {
    tokio::select! {
        biased;
        _ = &mut cancelled => return Err(DownloadCancelled.into()),
        result = receive => result?,
    }
    tokio::task::spawn_blocking(move || {
        check_download_cancelled(&mut cancelled)?;
        publish(temp)
    })
    .await?
}

fn publish_new_file(temp: tempfile::NamedTempFile, destination: &Path) -> Result<()> {
    temp.persist_noclobber(destination)
        .map_err(|error| error.error)
        .with_context(|| format!("Saving {}", destination.display()))?;
    Ok(())
}

async fn download_output(destination: &Path) -> Result<(tempfile::NamedTempFile, File)> {
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_owned();
    let (temp, output) = tokio::task::spawn_blocking(move || {
        let temp = tempfile::NamedTempFile::new_in(parent)?;
        let output = temp.reopen()?;
        Ok::<_, std::io::Error>((temp, output))
    })
    .await??;
    Ok((temp, File::from_std(output)))
}

async fn receive_file(
    socket: &Path,
    session: &str,
    block: &str,
    remote_path: &str,
    output: &mut File,
    limit: u64,
    mut report: impl FnMut(DownloadProgress),
) -> Result<()> {
    let mut files = Files::open(socket, session, block).await?;
    let result = files
        .method(
            "com.superlogical.terminal.download_begin",
            json!({"ref":format!("download:{}",Uuid::new_v4()),"path":remote_path}),
        )
        .await?;
    let mut data = timeout(WAIT, bytes(socket, &result["ticket"])).await??;
    let mut eof = false;
    let mut progress = DownloadProgress {
        received: 0,
        expected: result["size"].as_u64(),
    };
    report(progress);
    loop {
        match timeout(WAIT, data.next()).await?.transpose()? {
            Some(Message::Binary(b)) if !eof => {
                if b.is_empty() {
                    eof = true
                } else {
                    progress.received = progress
                        .received
                        .checked_add(b.len() as u64)
                        .context("File is too large")?;
                    ensure!(
                        progress.received <= limit,
                        "File is too large for the inline preview"
                    );
                    output.write_all(&b).await?;
                    report(progress);
                }
            }
            Some(Message::Close(Some(frame))) if eof && u16::from(frame.code) == 1000 => break,
            Some(Message::Ping(_)) => timeout(WAIT, data.flush()).await??,
            Some(Message::Pong(_)) => (),
            Some(Message::Close(frame)) => bail!("Incomplete Rex download: {frame:?}"),
            _ => bail!("Incomplete Rex download"),
        }
    }
    output.flush().await?;
    Ok(())
}

fn shell_word(path: &str) -> Result<String> {
    ensure!(
        !path.is_empty() && !path.chars().any(char::is_control),
        "Cannot enter an empty path or one containing terminal control characters"
    );
    Ok(format!("'{}'", path.replace('\'', "'\\''")))
}

pub async fn insert_path(socket: &Path, session: &str, block: &str, path: &str) -> Result<()> {
    let mut files = Files::open(socket, session, block).await?;
    files.input(Input::Paste(shell_word(path)?)).await
}

pub async fn change_directory(socket: &Path, session: &str, block: &str, path: &str) -> Result<()> {
    let chosen = list(socket, session, block, path, "", false).await?.path;
    let mut files = Files::open(socket, session, block).await?;
    let mut command = String::from("cd ");
    command.push_str(&shell_word(&chosen)?);
    files.input(Input::Paste(command)).await?;
    files.input(Input::DirectKey(json!({"key":"enter","text":"","unshifted_codepoint":0,"mods":"","consumed_mods":"","action":"press","composing":false}))).await
}

#[cfg(test)]
mod download_tests {
    use super::*;
    use std::{fs, io::Write};

    #[tokio::test]
    async fn cancellation_after_receipt_prevents_publication() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let staged = tempfile::NamedTempFile::new_in(directory.path())?;
        let (cancel, cancelled) = oneshot::channel();
        let result = receive_and_publish(
            async {
                cancel.send(()).unwrap();
                Ok(())
            },
            staged,
            cancelled,
            |_| panic!("publication started after cancellation"),
        )
        .await;
        assert!(result.unwrap_err().is::<DownloadCancelled>());
        assert_eq!(fs::read_dir(directory.path())?.count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn cancellation_during_publication_reports_the_actual_result() -> Result<()> {
        for collision in [false, true] {
            let directory = tempfile::tempdir()?;
            let destination = directory.path().join("saved.bin");
            let mut staged = tempfile::NamedTempFile::new_in(directory.path())?;
            staged.write_all(b"downloaded data")?;
            let (cancel, cancelled) = oneshot::channel();
            let (started, publishing) = oneshot::channel();
            let (release, paused) = oneshot::channel();
            let path = destination.clone();
            let mut task = tokio::spawn(receive_and_publish(
                async { Ok(()) },
                staged,
                cancelled,
                move |temp| {
                    started.send(()).unwrap();
                    paused.blocking_recv()?;
                    publish_new_file(temp, &path)
                },
            ));

            timeout(Duration::from_secs(5), publishing).await??;
            cancel.send(()).unwrap();
            assert!(timeout(Duration::from_millis(30), &mut task).await.is_err());
            assert!(!destination.exists());
            if collision {
                fs::write(&destination, b"existing data")?;
            }
            release.send(()).unwrap();
            let result = task.await?;
            if collision {
                assert_eq!(
                    result
                        .unwrap_err()
                        .downcast_ref::<std::io::Error>()
                        .map(|error| error.kind()),
                    Some(std::io::ErrorKind::AlreadyExists)
                );
                assert_eq!(fs::read(&destination)?, b"existing data");
            } else {
                result?;
                assert_eq!(fs::read(&destination)?, b"downloaded data");
            }
            assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        }
        Ok(())
    }
}
