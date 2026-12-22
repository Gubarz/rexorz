//! File and path operations on the machine that runs the selected terminal.
//! The ticket-issuing control connection remains attached until its data streams finish.
pub mod block_drag;
use crate::Result;
use crate::connection::{
    Input, Socket, control_socket_with_revision, data_handshake, request_with_events, revision,
    ticket_hello,
};
use crate::error::{Context, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    fs::File,
    io::{AsyncRead, AsyncWriteExt},
    sync::oneshot,
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(30);
const PROTOCOL: &str = "rex.data.bytes.v1";
const FILES_ONLY: &str = "This terminal accepts individual files only. To transfer a folder, update Rex Server on the destination host.";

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

#[derive(Deserialize)]
struct Requested {
    item: usize,
    r#ref: String,
}

#[derive(Debug, PartialEq)]
enum UploadTarget {
    Drop { host_id: Option<String> },
    Terminal,
}

impl UploadTarget {
    fn from_description(description: &Value) -> Result<Self> {
        let block = &description["block"];
        if block["drop"]
            .as_array()
            .is_some_and(|kinds| !kinds.is_empty())
        {
            return Ok(Self::Drop {
                host_id: block["host_id"].as_str().map(str::to_owned),
            });
        }
        ensure!(
            block["creator_name"] == "com.superlogical.terminal"
                && !description["api"]["methods"]["upload_begin"].is_null(),
            "This pane does not accept file uploads."
        );
        Ok(Self::Terminal)
    }
}

impl Files<'_> {
    async fn upload_target(&mut self) -> Result<UploadTarget> {
        if self.revision < 49 {
            return Ok(UploadTarget::Terminal);
        }
        // A remote pane can support fewer file operations than its session's server.
        let (_, description) = timeout(
            WAIT,
            request_with_events(
                &mut self.control,
                "block",
                "session.describe_block",
                json!({"session_id":self.session,"block_id":self.block}),
                |_| {},
            ),
        )
        .await??;
        UploadTarget::from_description(&description)
    }

    async fn request_drop(&mut self, args: Value) -> Result<Vec<Requested>> {
        let (_, result)=timeout(WAIT, request_with_events(&mut self.control,"drop-items","block.method",
            json!({"session_id":self.session,"block_id":self.block,"method":"drop","args":args}), |_|{})).await??;
        if result["send"].is_null() {
            Ok(Vec::new())
        } else {
            Ok(serde_json::from_value(result["send"].clone())?)
        }
    }
    async fn drop_ticket(&mut self, data_ref: &str) -> Result<Value> {
        let (_, ticket)=timeout(WAIT,request_with_events(&mut self.control,"drop-data","data.connect",
            json!({"session_id":self.session,"block_id":self.block,"data_ref_id":data_ref,"subprotocol":PROTOCOL}), |_|{})).await??;
        Ok(ticket["ticket"].clone())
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
    file: impl AsyncRead + Unpin,
    expected: Option<u64>,
    report: impl Fn(u64),
) -> Result<()> {
    let data = timeout(WAIT, bytes(&socket, &ticket)).await??;
    let (mut tx, mut rx) = data.split();
    let write = async move {
        let mut chunks = tokio_util::io::ReaderStream::with_capacity(file, 64 * 1024);
        let mut total = 0u64;
        while let Some(chunk) = chunks.next().await.transpose()? {
            total += chunk.len() as u64;
            ensure!(
                expected.is_none_or(|size| total <= size),
                "The file grew during upload"
            );
            timeout(WAIT, tx.send(Message::Binary(chunk))).await??;
            report(total);
        }
        ensure!(
            expected.is_none_or(|size| total == size),
            "The file shrank during upload"
        );
        timeout(WAIT, tx.send(Message::Binary(Vec::new().into()))).await??;
        Ok::<_, crate::ApiError>(tx)
    };
    let acknowledge = async {
        loop {
            if upload_ack(rx.next().await.transpose()?)? {
                return Ok::<_, crate::ApiError>(());
            }
        }
    };
    tokio::pin!(write, acknowledge);
    tokio::select! {
        sent = &mut write => {
            let mut data = sent?.reunite(rx).map_err(|_| crate::error::protocol_error!("upload socket split mismatch"))?;
            timeout(WAIT, async {
                loop {
                    match data.next().await.transpose()? {
                        Some(Message::Ping(_)) => data.flush().await?,
                        message => {
                            if upload_ack(message)? {
                                return Ok::<_, crate::ApiError>(());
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
    drop_items(socket, session, block, paths, None, 4, |_, _| {})
        .await
        .map(|_| ())
}

pub async fn drop_text(
    socket: &Path,
    session: &str,
    block: &str,
    text: &str,
    at: (u16, u16),
) -> Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    ensure!(
        (1..=64 * 1024).contains(&text.len()),
        "Dropped text must be between 1 byte and 64 KiB"
    );
    let mut files = Files::open(socket, session, block).await?;
    let requests = files
        .request_drop(json!({
            "at": {"x":at.0,"y":at.1},
            "items": [{"kind":"data","mime":"text/plain","data":STANDARD.encode(text)}]
        }))
        .await?;
    ensure!(
        requests.is_empty(),
        "Unexpected upload request for inline text"
    );
    Ok(())
}

pub async fn drop_items(
    socket: &Path,
    session: &str,
    block: &str,
    paths: &[PathBuf],
    at: Option<(u16, u16)>,
    concurrency: usize,
    report: impl Fn(usize, u64) + Clone + Send + Sync + 'static,
) -> Result<Vec<PathBuf>> {
    ensure!(!paths.is_empty(), "Choose files or folders to upload");
    FileDrop::open(socket, session, block)
        .await?
        .send(paths, at, concurrency, report)
        .await
}

/// An attachment shared by successive, independently cancellable items in one drop.
pub struct FileDrop<'a> {
    socket: &'a Path,
    files: Files<'a>,
    target: UploadTarget,
}

impl<'a> FileDrop<'a> {
    pub async fn open(socket: &'a Path, session: &'a str, block: &'a str) -> Result<Self> {
        let mut files = Files::open(socket, session, block).await?;
        let target = files.upload_target().await?;
        Ok(Self {
            socket,
            files,
            target,
        })
    }

    pub async fn send(
        &mut self,
        paths: &[PathBuf],
        at: Option<(u16, u16)>,
        concurrency: usize,
        report: impl Fn(usize, u64) + Clone + Send + Sync + 'static,
    ) -> Result<Vec<PathBuf>> {
        match &self.target {
            UploadTarget::Drop { host_id } => {
                drop_paths(
                    self.socket,
                    &mut self.files,
                    host_id.as_deref(),
                    paths,
                    at,
                    concurrency,
                    report,
                )
                .await
            }
            UploadTarget::Terminal => {
                upload_regular_files(self.socket, &mut self.files, paths, concurrency, report)
                    .await?;
                Ok(Vec::new())
            }
        }
    }
}

async fn upload_regular_files(
    socket: &Path,
    files: &mut Files<'_>,
    paths: &[PathBuf],
    concurrency: usize,
    report: impl Fn(usize, u64) + Clone + Send + Sync + 'static,
) -> Result<()> {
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
            ensure!(!metadata.is_dir(), "{FILES_ONLY}");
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
        ensure!(!metadata.is_dir(), "{FILES_ONLY}");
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
    upload_inputs(socket, files, inputs, concurrency, report).await
}

/// Stage an in-memory file on the terminal's host and insert its path in the pane.
pub async fn upload_bytes(
    socket: &Path,
    session: &str,
    block: &str,
    name: &str,
    bytes: Vec<u8>,
) -> Result<()> {
    upload_clipboard(socket, session, block, name, bytes, |_| {}).await
}

pub async fn upload_clipboard(
    socket: &Path,
    session: &str,
    block: &str,
    name: &str,
    bytes: Vec<u8>,
    report: impl Fn(u64) + Clone + Send + Sync + 'static,
) -> Result<()> {
    ensure!(
        Path::new(name).file_name().and_then(|n| n.to_str()) == Some(name)
            && !name.chars().any(char::is_control),
        "Expected a filename for the upload"
    );
    let len = bytes.len() as u64;
    let mut files = Files::open(socket, session, block).await?;
    if matches!(files.upload_target().await?, UploadTarget::Drop { .. }) {
        let requested = files
            .request_drop(json!({"items":[{"kind":"file","name":name,"size":len}]}))
            .await?;
        ensure!(
            requested.len() == 1 && requested[0].item == 0,
            "Rex did not request the clipboard image"
        );
        let ticket = files.drop_ticket(&requested[0].r#ref).await?;
        let name = name.to_owned();
        let archive = tokio::task::spawn_blocking(move || {
            let mut tar = tar::Builder::new(Vec::new());
            let mut header = tar::Header::new_gnu();
            header.set_size(len);
            header.set_mode(0o644);
            tar.append_data(&mut header, name, bytes.as_slice())?;
            tar.into_inner()
        })
        .await??;
        return send_file(
            socket.to_owned(),
            ticket,
            std::io::Cursor::new(archive),
            None,
            report,
        )
        .await;
    }
    upload_inputs(
        socket,
        &mut files,
        vec![(name.to_owned(), std::io::Cursor::new(bytes), len)],
        1,
        move |_, n| report(n),
    )
    .await
}

async fn upload_inputs<R: AsyncRead + Unpin + Send + 'static>(
    socket: &Path,
    files: &mut Files<'_>,
    inputs: Vec<(String, R, u64)>,
    concurrency: usize,
    report: impl Fn(usize, u64) + Clone + Send + Sync + 'static,
) -> Result<()> {
    let count = inputs.len();
    let batch = Uuid::new_v4().to_string();
    let mut tasks = tokio::task::JoinSet::new();
    for (index, (name, file, len)) in inputs.into_iter().enumerate() {
        if tasks.len() >= concurrency.clamp(1, 16)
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
        let report = report.clone();
        tasks.spawn(send_file(
            socket.to_owned(),
            result["ticket"].clone(),
            file,
            Some(len),
            move |sent| report(index, sent),
        ));
    }
    while let Some(done) = tasks.join_next().await {
        done??;
    }
    Ok(())
}

async fn drop_paths(
    socket: &Path,
    files: &mut Files<'_>,
    host_id: Option<&str>,
    paths: &[PathBuf],
    at: Option<(u16, u16)>,
    concurrency: usize,
    report: impl Fn(usize, u64) + Clone + Send + Sync + 'static,
) -> Result<Vec<PathBuf>> {
    let local = if crate::endpoint::is_personal_server_socket(socket) {
        let (_, status) = timeout(
            WAIT,
            request_with_events(
                &mut files.control,
                "server",
                "server.status",
                json!({}),
                |_| {},
            ),
        )
        .await??;
        status["host_id"]
            .as_str()
            .filter(|id| !id.is_empty())
            .is_some_and(|id| host_id == Some(id))
    } else {
        false
    };
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let meta = tokio::fs::metadata(path).await?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .context("Rex filenames must be UTF-8")?;
        let mut item = if meta.is_dir() {
            json!({"kind":"directory", "name":name})
        } else {
            ensure!(
                meta.is_file(),
                "Choose a file or folder: {}",
                path.display()
            );
            json!({"kind":"file", "name":name, "size":meta.len()})
        };
        if local && path.is_absolute() {
            item["path"] = json!(path);
        }
        items.push(item);
    }
    let mut args = json!({"items":items});
    if let Some((x, y)) = at {
        args["at"] = json!({"x":x,"y":y});
    }
    let requested = files.request_drop(args).await?;
    let accepted_paths = paths
        .iter()
        .enumerate()
        .filter(|(index, path)| {
            local && path.is_absolute() && !requested.iter().any(|r| r.item == *index)
        })
        .map(|(_, path)| path.clone())
        .collect();
    let mut tasks = tokio::task::JoinSet::new();
    for Requested {
        item,
        r#ref: data_ref,
    } in requested
    {
        let path = paths
            .get(item)
            .context("Rex requested an unknown drop item")?
            .clone();
        if tasks.len() >= concurrency.clamp(1, 16)
            && let Some(done) = tasks.join_next().await
        {
            done??;
        }
        let ticket = files.drop_ticket(&data_ref).await?;
        let socket = socket.to_owned();
        let report = report.clone();
        tasks.spawn(async move {
            // A drop stream is a tar with exactly one root named after the selected item.
            let (reader, writer) = tokio::io::duplex(128 * 1024);
            let writer = tokio_util::io::SyncIoBridge::new(writer);
            let pack = tokio::task::spawn_blocking(move || {
                let name = path.file_name().context("Missing file name")?;
                let mut tar = tar::Builder::new(writer);
                tar.follow_symlinks(false);
                if std::fs::symlink_metadata(&path)?.is_dir() {
                    tar.append_dir_all(name, &path)?;
                } else {
                    tar.append_path_with_name(&path, name)?;
                }
                tar.finish()?;
                Ok::<(), crate::ApiError>(())
            });
            let stream = send_file(socket, ticket, reader, None, move |sent| report(item, sent));
            tokio::try_join!(async { pack.await? }, stream)?;
            Ok::<(), crate::ApiError>(())
        });
    }
    while let Some(done) = tasks.join_next().await {
        done??;
    }
    Ok(accepted_paths)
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
        return Err(crate::ApiError::DownloadCancelled);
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
        _ = &mut cancelled => return Err(crate::ApiError::DownloadCancelled),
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

/// Consume each part after Rex accepts it so retrying a failed upload does not paste the draft twice.
pub async fn send_composed(
    socket: &Path,
    session: &str,
    block: &str,
    text: &mut String,
    paths: &mut Vec<PathBuf>,
    concurrency: usize,
) -> Result<()> {
    let mut files = Files::open(socket, session, block).await?;
    if !paths.is_empty() {
        if !text.is_empty() {
            let mut prefix = text.clone();
            if !prefix.ends_with(char::is_whitespace) {
                prefix.push(' ');
            }
            files.input(Input::Paste(prefix)).await?;
            text.clear();
        }
        drop_items(socket, session, block, paths, None, concurrency, |_, _| {}).await?;
        paths.clear();
    }
    if files.revision >= revision::TERMINAL_INPUT {
        let mut parts = Vec::with_capacity(2);
        if !text.is_empty() {
            parts.push(json!({"paste":text}));
        }
        parts.push(json!({"key":"enter"}));
        files
            .method("com.superlogical.terminal.input", json!({"parts":parts}))
            .await?;
    } else {
        if !text.is_empty() {
            files.input(Input::Paste(text.clone())).await?;
            text.clear();
        }
        files
            .input(Input::DirectKey(crate::connection::KeyInput::press(
                "enter",
            )))
            .await?;
    }
    text.clear();
    Ok(())
}

pub async fn change_directory(socket: &Path, session: &str, block: &str, path: &str) -> Result<()> {
    let chosen = list(socket, session, block, path, "", false).await?.path;
    let mut files = Files::open(socket, session, block).await?;
    let mut command = String::from("cd ");
    command.push_str(&shell_word(&chosen)?);
    files.input(Input::Paste(command)).await?;
    files
        .input(Input::DirectKey(crate::connection::KeyInput::press(
            "enter",
        )))
        .await
}

#[cfg(test)]
mod upload_tests {
    use super::*;

    #[test]
    fn mixed_host_transfers_follow_the_destination_panes_methods() -> Result<()> {
        let mut pane = json!({
            "block": {"creator_name":"com.superlogical.terminal","host_id":"peer"},
            "api":{"methods":{"upload_begin":{}}}
        });
        assert_eq!(
            UploadTarget::from_description(&pane)?,
            UploadTarget::Terminal
        );
        pane["block"]["drop"] = json!(["file", "directory"]);
        assert_eq!(
            UploadTarget::from_description(&pane)?,
            UploadTarget::Drop {
                host_id: Some("peer".into())
            }
        );
        pane["block"]["drop"] = json!([]);
        pane["block"]["creator_name"] = json!("com.superlogical.fs");
        assert!(UploadTarget::from_description(&pane).is_err());
        pane["block"]["creator_name"] = json!("com.superlogical.terminal");
        pane["api"]["methods"] = json!({});
        assert!(UploadTarget::from_description(&pane).is_err());
        Ok(())
    }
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
        assert!(matches!(
            result.unwrap_err().without_context(),
            crate::ApiError::DownloadCancelled
        ));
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
                    result.unwrap_err().io_kind(),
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
