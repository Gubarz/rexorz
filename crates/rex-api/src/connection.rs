use crate::workspace::{SessionView, program_resume::ResumeRecords};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    fmt,
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(all(test, unix))]
use tokio::net::UnixStream;
use tokio::time::timeout;
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{
        Bytes, Message, Utf8Bytes, client::IntoClientRequest, http::header::SEC_WEBSOCKET_PROTOCOL,
    },
};

mod local_stream;
#[cfg(windows)]
pub(crate) use local_stream::is_local_pipe;
pub(crate) mod revision;
mod terminal_plain;
#[cfg_attr(windows, path = "connection/terminal_socket_windows.rs")]
mod terminal_socket;
use terminal_socket::TerminalSocket;
mod workspace_control;
pub(crate) use workspace_control::WorkspaceControl;
pub use workspace_control::{
    PromptResponder, ScriptHost, TerminalClipboardEvents, TerminalClipboardWrite,
};

pub(crate) type Socket = WebSocketStream<local_stream::LocalStream>;
#[cfg(unix)]
pub type LocalPeer = tokio::net::unix::UCred;
#[cfg(windows)]
pub struct LocalPeer(u64);

#[cfg(windows)]
impl LocalPeer {
    pub(crate) fn pid(&self) -> u64 {
        self.0
    }
}

#[cfg(unix)]
pub(crate) fn local_peer(socket: &Socket) -> Option<LocalPeer> {
    socket.get_ref().peer_cred().ok()
}

#[cfg(windows)]
pub(crate) fn local_peer(socket: &Socket) -> Option<LocalPeer> {
    crate::windows_account::rex_pipe_pid(socket.get_ref()).map(LocalPeer)
}
pub(crate) const CONTROL: &str = "rex.control.v1";
pub(crate) const TERMINAL: &str = "rex.data.terminal.v1";

/// A definitive rejection from Rex or a stale local target. The control connection
/// remains synchronized and can carry the next interaction.
#[derive(Clone, Debug)]
pub struct RequestRejected {
    method: String,
    error: Value,
}

impl fmt::Display for RequestRejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.method, self.error)
    }
}

impl std::error::Error for RequestRejected {}

impl RequestRejected {
    pub(crate) fn no_selection() -> Self {
        Self::local("no_selection", "Select a session first")
    }

    pub(crate) fn local(code: &str, message: &str) -> Self {
        Self {
            method: "workspace".into(),
            error: json!({"code":code, "message":message, "status":409}),
        }
    }

    pub(crate) fn code(&self) -> Option<&str> {
        self.error["code"].as_str()
    }

    pub(crate) fn message(&self) -> Option<&str> {
        self.error["message"].as_str()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Key(Value),
    /// Send a synthetic key directly to the block, bypassing Rex key bindings.
    DirectKey(Value),
    KeySequence {
        key: Value,
        prefix: Vec<String>,
    },
    Paste(String),
    Theme(Value),
    Mouse(Value),
    Wheel(Value),
    Focus(bool),
    Resize {
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    },
}

pub struct Attachment {
    control: Socket,
    revision: u64,
    data: TerminalData,
    session_id: String,
    block_id: String,
    request_id: u64,
    requested_ownership: bool,
}

/// A pinned desktop pane reads terminal output while its ordered input requests
/// are in flight. Both sockets retain the identity established during attach.
pub struct PaneControl {
    control: WorkspaceControl,
    pub session_id: String,
    block_id: String,
    request_id: u64,
    requested_ownership: bool,
}

impl PaneControl {
    pub fn clipboard_events(&self) -> TerminalClipboardEvents {
        self.control.clipboard.clone()
    }

    pub fn block_id(&self) -> &str {
        &self.block_id
    }

    pub async fn begin_input(
        &mut self,
        input: Input,
    ) -> Result<impl Future<Output = Result<()>> + use<>> {
        let claim = self.control.revision() >= revision::BLOCK_OWNERSHIP
            && input.requires_ownership()
            && !self.requested_ownership;
        let (method, payload) = input.into_request(&self.session_id, &self.block_id)?;
        self.request_id = self
            .request_id
            .checked_add(1)
            .context("Rex request ID overflow")?;
        if claim {
            self.control
                .request(
                    format!("claim-{}", self.request_id),
                    "session.own_block",
                    ownership_args(&self.session_id, &self.block_id),
                    |_| {},
                )
                .await?;
            self.requested_ownership = true;
        }
        self.control.start_input(self.request_id, method, payload)
    }

    pub async fn wait_for_close(&mut self) -> Result<()> {
        loop {
            self.control.next_event().await?;
        }
    }

    pub async fn close(&mut self) -> Result<()> {
        self.control.close().await
    }
}

impl Attachment {
    pub fn into_pane(self) -> (PaneControl, TerminalData) {
        let control = PaneControl {
            control: WorkspaceControl::new(self.control, self.revision),
            session_id: self.session_id,
            block_id: self.block_id,
            request_id: self.request_id,
            requested_ownership: self.requested_ownership,
        };
        (control, self.data)
    }

    pub async fn open(path: &Path, session: Option<&str>, block: Option<&str>) -> Result<Self> {
        Self::open_with_compression(path, session, block, false).await
    }

    pub async fn open_with_compression(
        path: &Path,
        session: Option<&str>,
        block: Option<&str>,
        compression: bool,
    ) -> Result<Self> {
        timeout(
            Duration::from_secs(10),
            Self::connect(path, session, block, "cli", "rexorz-headless", compression),
        )
        .await
        .context("timed out opening the Rex terminal")?
    }

    pub async fn open_interactive(
        path: &Path,
        session: Option<&str>,
        block: Option<&str>,
    ) -> Result<Self> {
        Self::open_interactive_with_compression(path, session, block, false).await
    }

    pub async fn open_interactive_with_compression(
        path: &Path,
        session: Option<&str>,
        block: Option<&str>,
        compression: bool,
    ) -> Result<Self> {
        timeout(
            Duration::from_secs(10),
            Self::connect(path, session, block, "app", "rexorz", compression),
        )
        .await
        .context("timed out opening the Rex terminal")?
    }

    async fn connect(
        path: &Path,
        session: Option<&str>,
        block: Option<&str>,
        kind: &str,
        name: &str,
        compression: bool,
    ) -> Result<Self> {
        let (mut control, revision) = control_socket_with_revision(path, kind, name).await?;
        let mut args = json!({"event_scope":"session"});
        if let Some(id) = session {
            args["attach_session_ids"] = json!([id]);
        }
        let mut reply = request(&mut control, "bootstrap", "session.bootstrap", args).await?;
        let boot = &reply.payload;
        let selected = match session {
            Some(id) => boot["attached_sessions"]
                .as_array()
                .and_then(|all| all.iter().find(|s| s["session"]["session_id"] == id))
                .with_context(|| format!("session {id} was not found"))?,
            None => boot
                .get("selected_session")
                .filter(|s| !s.is_null())
                .context("server has no sessions")?,
        };
        let mut view: SessionView =
            serde_json::from_value(selected["view"].clone()).context("invalid Rex session view")?;
        // A view event may reach the client before the snapshot response.
        // Once we select a block, --follow remains attached to that identity.
        while reply.has_newer_view(&view) {
            reply = request(
                &mut control,
                "view",
                "session.view",
                json!({"session_id": view.session_id}),
            )
            .await?;
            view = serde_json::from_value(reply.payload.take())
                .context("invalid refreshed session view")?;
        }
        let target = view.target(block)?.to_owned();
        let data = TerminalData::connect(path, compression, async {
            Ok(request(
                &mut control,
                "ticket",
                "data.connect",
                ticket_args(&view.session_id, &target),
            )
            .await?
            .payload)
        })
        .await?;
        Ok(Self {
            control,
            revision,
            data,
            session_id: view.session_id,
            block_id: target,
            request_id: 0,
            requested_ownership: false,
        })
    }

    pub fn channel_nonce(&self) -> u64 {
        self.data.channel_nonce()
    }

    pub fn target_ids(&self) -> (&str, &str) {
        (&self.session_id, &self.block_id)
    }

    /// Send one interaction on this attachment's ordered control connection.
    /// A timeout leaves delivery uncertain. Close the attachment in that case.
    pub async fn input(&mut self, input: Input) -> Result<()> {
        let claim = self.revision >= revision::BLOCK_OWNERSHIP
            && input.requires_ownership()
            && !self.requested_ownership;
        let (method, payload) = input.into_request(&self.session_id, &self.block_id)?;
        if claim {
            self.control_request(
                "session.own_block",
                ownership_args(&self.session_id, &self.block_id),
            )
            .await?;
            self.requested_ownership = true;
        }
        self.control_request(method, payload).await
    }

    async fn control_request(&mut self, method: &str, payload: Value) -> Result<()> {
        self.request_id = self
            .request_id
            .checked_add(1)
            .context("Rex request ID overflow")?;
        let id = self.request_id.to_string();
        timeout(
            Duration::from_secs(10),
            request(&mut self.control, &id, method, payload),
        )
        .await
        .with_context(|| format!("timed out waiting for {method}"))??;
        Ok(())
    }

    pub async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            tokio::select! {
                chunk = self.data.next_chunk() => return chunk,
                msg = next_message(&mut self.control) => match msg? {
                    Some(Message::Text(_)) => continue,
                    None => return Ok(None),
                    _ => bail!("unexpected message on Rex control connection"),
                }
            }
        }
    }

    /// A clean close releases session membership and all of this viewer's streams.
    pub async fn close(&mut self) -> Result<()> {
        let data = self.data.close().await;
        let control = close_socket(&mut self.control).await;
        data.and(control)
    }
}

impl Input {
    pub(crate) fn requires_ownership(&self) -> bool {
        matches!(self, Input::Resize { .. } | Input::Theme(_))
    }

    pub(crate) fn into_request(self, session: &str, block: &str) -> Result<(&'static str, Value)> {
        let mut payload = json!({"session_id": session, "block_id": block});
        let event = |kind: &str, fields: Value| {
            (
                "block.event",
                "event",
                json!({"type": kind, "payload": fields}),
            )
        };
        let (method, field, value) = match self {
            Input::Key(key) => ("client.key", "key", key),
            Input::DirectKey(key) => event("key", key),
            Input::KeySequence { key, prefix } => {
                payload["prefix"] = json!(prefix);
                ("client.key", "key", key)
            }
            Input::Paste(text) => event("paste", json!({"text": text})),
            Input::Theme(theme) => ("com.superlogical.terminal.set_theme", "args", theme),
            Input::Mouse(mouse) => event("mouse", mouse),
            Input::Wheel(wheel) => event("wheel", wheel),
            Input::Focus(focused) => event(
                "focus",
                json!({"action": if focused { "in" } else { "out" }}),
            ),
            Input::Resize {
                cols,
                rows,
                cell_width_px,
                cell_height_px,
            } => {
                if cols == 0
                    || rows == 0
                    || !(1..=65535).contains(&cell_width_px)
                    || !(1..=65535).contains(&cell_height_px)
                {
                    return Err(RequestRejected::local(
                        "bad_request",
                        "Rex terminal dimensions must be in 1..=65535",
                    )
                    .into());
                }
                let args = json!({
                    "columns": cols, "rows": rows,
                    "cell_width_px": cell_width_px, "cell_height_px": cell_height_px,
                });
                ("com.superlogical.terminal.resize", "args", args)
            }
        };
        payload[field] = value;
        Ok((method, payload))
    }
}

pub(crate) fn ownership_args(session: &str, block: &str) -> Value {
    json!({"session_id":session,"block_ids":[block],"mode":"request"})
}

pub(crate) fn ticket_args(session: &str, block: &str) -> Value {
    json!({"session_id":session,"block_id":block,"data_ref_id":"terminal","subprotocol":TERMINAL})
}

/// A failure on the terminal data connection. Its workspace control socket remains usable.
#[derive(Debug)]
pub struct TerminalDataError;

impl fmt::Display for TerminalDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("opening Rex terminal data stream")
    }
}

impl std::error::Error for TerminalDataError {}

impl TerminalDataError {
    pub fn can_retry(error: &anyhow::Error) -> bool {
        use tokio_tungstenite::tungstenite::{Error, error::ProtocolError};

        error.is::<Self>()
            && (error.is::<std::io::Error>()
                || error.is::<tokio::time::error::Elapsed>()
                || error.is::<DataInterruption>()
                || matches!(
                    error.downcast_ref::<Error>(),
                    Some(
                        Error::Io(_) | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake)
                    )
                ))
    }
}

/// One terminal replica's data stream. Input and session membership belong to the control client.
pub struct TerminalData {
    socket: TerminalSocket,
    path: PathBuf,
    compression: bool,
    nonce: u64,
    token: [u8; 16],
}

/// A data-only interruption. The control identity and any acknowledged input remain valid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataInterruption {
    Resume,
    FreshSnapshot,
}

impl fmt::Display for DataInterruption {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Resume => "Rex terminal data connection interrupted",
            Self::FreshSnapshot => "Rex terminal data stream requires a new snapshot",
        })
    }
}
impl std::error::Error for DataInterruption {}

impl TerminalData {
    pub(crate) async fn connect(
        path: &Path,
        compression: bool,
        ticket: impl Future<Output = Result<Value>>,
    ) -> Result<Self> {
        let opening = TerminalSocket::open(path, compression);
        tokio::pin!(opening, ticket);
        let (reply, opened) = tokio::select! {
            reply = &mut ticket => (reply?, None),
            data = &mut opening => (ticket.await?, Some(data)),
        };
        timeout(Duration::from_secs(10), async {
            let mut data = match opened {
                Some(data) => data?,
                None => opening.await?,
            };
            let welcome = data.hello(ticket_hello(&reply["ticket"])?).await?;
            Self::from_welcome(path, compression, data, &welcome)
        })
        .await
        .context("timed out opening terminal data stream")
        .and_then(|result| result)
        .context(TerminalDataError)
    }

    async fn handshake(path: &Path, compression: bool, message: Vec<u8>) -> Result<Self> {
        let mut data = TerminalSocket::open(path, compression).await?;
        let welcome = data.hello(message).await?;
        Self::from_welcome(path, compression, data, &welcome)
    }

    fn from_welcome(
        path: &Path,
        compression: bool,
        data: TerminalSocket,
        welcome: &[u8],
    ) -> Result<Self> {
        ensure!(
            welcome[17..20] == [0; 3],
            "invalid Rex terminal data welcome"
        );
        let nonce = u64::from_le_bytes(welcome[24..32].try_into()?);
        ensure!(nonce != 0, "Rex supplied an invalid zero channel nonce");
        Ok(Self {
            socket: data,
            nonce,
            path: path.to_owned(),
            compression,
            token: welcome[1..17].try_into()?,
        })
    }

    /// Resume after exactly the bytes accepted by the existing replica, including
    /// partial snapshots and live control records. A WELCOME rotates the token.
    pub async fn resume(&self, accepted: u64) -> Result<Self> {
        let mut message = Vec::with_capacity(25);
        message.push(0x02);
        message.extend_from_slice(&self.token);
        message.extend_from_slice(&accepted.to_le_bytes());
        let mut replacement = timeout(
            Duration::from_secs(10),
            Self::handshake(&self.path, self.compression, message),
        )
        .await
        .context("timed out resuming terminal data stream")??;
        if replacement.nonce != self.nonce {
            let _ = replacement.close().await;
            bail!("Rex changed the channel nonce on data resume");
        }
        Ok(replacement)
    }

    pub fn channel_nonce(&self) -> u64 {
        self.nonce
    }

    pub async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        Ok(self.next_payload().await?.map(Vec::from))
    }

    /// Return the WebSocket payload directly for incremental terminal decoders.
    pub async fn next_payload(&mut self) -> Result<Option<Bytes>> {
        match self.socket.receive().await? {
            Some(Message::Binary(bytes)) => Ok(Some(bytes)),
            Some(Message::Close(Some(frame))) => {
                match (u16::from(frame.code), frame.reason.as_str()) {
                    (1000, _) | (1001, "data provider canceled") | (4000, "block closed") => {
                        Ok(None)
                    }
                    (1001, "keepalive timeout") => Err(DataInterruption::Resume.into()),
                    (1013, "data reconnect required") => {
                        Err(DataInterruption::FreshSnapshot.into())
                    }
                    _ => bail!(
                        "Rex closed terminal data ({}): {}",
                        frame.code,
                        frame.reason
                    ),
                }
            }
            Some(Message::Close(None)) | None => Err(DataInterruption::Resume.into()),
            _ => bail!("unexpected message on Rex terminal data stream"),
        }
    }

    pub async fn close(&mut self) -> Result<()> {
        timeout(Duration::from_secs(2), self.socket.close())
            .await
            .context("timed out closing Rex terminal data stream")?
    }
}

pub(crate) async fn close_socket(socket: &mut Socket) -> Result<()> {
    timeout(Duration::from_secs(2), terminal_plain::close_plain(socket))
        .await
        .context("timed out closing Rex control connection")?
}

impl SessionView {
    fn target(&self, explicit: Option<&str>) -> Result<&str> {
        let active = self
            .windows
            .iter()
            .find(|w| Some(&w.window_id) == self.active_window_id.as_ref());
        let mut all = self
            .windows
            .iter()
            .flat_map(|w| &w.layers)
            .flat_map(|l| &l.blocks);
        if let Some(id) = explicit {
            let block = all
                .find(|b| b.block_id == id)
                .with_context(|| format!("block {id} not found in the selected session view"))?;
            ensure!(
                block.creator_name == "com.superlogical.terminal",
                "selected block is not a Rex terminal"
            );
            return Ok(&block.block_id);
        }
        let terminals = all.filter(|b| b.creator_name == "com.superlogical.terminal");
        let focused = active.and_then(|w| w.focused_block_id.as_ref());
        let block = terminals
            .clone()
            .find(|b| Some(&b.block_id) == focused)
            .or_else(|| terminals.into_iter().next())
            .context("selected session contains no visible terminal blocks")?;
        Ok(&block.block_id)
    }
}

pub(crate) async fn control_socket_with_revision(
    path: &Path,
    kind: &str,
    name: &str,
) -> Result<(Socket, u64)> {
    let mut control = upgrade(path, "/api/control", CONTROL).await?;
    let hello = json!({
        "type": "hello",
        "api_revision": revision::MAX,
        "api_min_revision": 0,
        "client": {
            "kind": kind, "name": name, "platform": std::env::consts::OS,
            "version": env!("CARGO_PKG_VERSION")
        }
    });
    control.send(Message::text(hello.to_string())).await?;
    let welcome = read_json(&mut control).await?;
    ensure!(
        welcome["type"] == "welcome" && welcome["protocol"] == CONTROL,
        "invalid Rex control welcome"
    );
    Ok((control, revision::negotiated(&welcome)?))
}

pub(crate) async fn upgrade(path: &Path, route: &str, protocol: &'static str) -> Result<Socket> {
    let transport = local_stream::connect(path)
        .await
        .with_context(|| format!("connecting to {}", path.display()))?;
    let mut request = format!("ws://localhost{route}").into_client_request()?;
    request
        .headers_mut()
        .insert(SEC_WEBSOCKET_PROTOCOL, protocol.parse()?);
    let (ws, response) = client_async(request, transport)
        .await
        .with_context(|| format!("opening {route}"))?;
    ensure!(
        response
            .headers()
            .get(SEC_WEBSOCKET_PROTOCOL)
            .and_then(|h| h.to_str().ok())
            == Some(protocol),
        "server did not agree to {protocol}"
    );
    Ok(ws)
}

struct ViewChange {
    seq: u64,
    session_id: String,
    revision: u64,
}

impl ViewChange {
    fn from_event(message: &Value) -> Option<Self> {
        let event = &message["payload"];
        let session = &event["payload"];
        let change = &session["event"];
        if event["type"] != "session_event" || change["type"] != "session_view_changed" {
            return None;
        }
        Some(Self {
            seq: message["seq"].as_u64()?,
            session_id: session["session_id"].as_str()?.to_owned(),
            revision: change["payload"]["revision"].as_u64()?,
        })
    }
}

struct Reply {
    payload: Value,
    seq: u64,
    changes: Vec<ViewChange>,
}

impl Reply {
    fn has_newer_view(&self, view: &SessionView) -> bool {
        self.changes.iter().any(|change| {
            change.seq > self.seq
                && change.session_id == view.session_id
                && change.revision > view.revision
        })
    }
}

async fn request(socket: &mut Socket, id: &str, method: &str, payload: Value) -> Result<Reply> {
    let mut changes = Vec::new();
    let (seq, payload) = request_with_events(socket, id, method, payload, |event| {
        if let Some(change) = ViewChange::from_event(event) {
            changes.push(change);
        }
    })
    .await?;
    Ok(Reply {
        seq,
        payload,
        changes,
    })
}

pub async fn call_api(
    path: &Path,
    method: &str,
    session: Option<&str>,
    mut args: Value,
) -> Result<Value> {
    ensure!(args.is_object(), "Rex API call requires an object payload");
    let limit = match method {
        "server.pairing.open" => 35,
        method if method.starts_with("server.tailscale.") => 15,
        _ => 5,
    };
    timeout(Duration::from_secs(limit), async {
        let (mut socket, revision) =
            control_socket_with_revision(path, "cli", "rexorz-plugin").await?;
        if let Some(session_id) = session {
            args["session_id"] = json!(session_id);
        }
        revision::prepare(revision, method, &mut args)?;
        if let Some(session_id) = session {
            request_with_events(
                &mut socket,
                "attach",
                "session.attach",
                json!({"session_id": session_id}),
                |_| {},
            )
            .await?;
        }
        let (_, value) = request_with_events(&mut socket, "1", method, args, |_| {}).await?;
        Ok(value)
    })
    .await
    .with_context(|| format!("timed out waiting for {method}"))?
}

pub async fn call_block_method<T: DeserializeOwned>(
    path: &Path,
    session: &str,
    block: &str,
    method: &str,
    args: impl Serialize,
) -> Result<T> {
    let args = serde_json::to_value(args).context("Encode Rex block arguments")?;
    let reply = call_api(
        path,
        method,
        Some(session),
        json!({ "block_id": block, "args": args }),
    )
    .await?;
    serde_json::from_value(reply)
        .with_context(|| format!("Invalid Rex block response for {method}"))
}

pub(crate) async fn request_with_events(
    socket: &mut Socket,
    id: &str,
    method: &str,
    payload: Value,
    mut on_event: impl FnMut(&Value),
) -> Result<(u64, Value)> {
    let resume = ResumeReply::for_request(method, &payload);
    socket
        .send(Message::text(
            json!({"type":"request","id":id,"method":method,"payload":payload}).to_string(),
        ))
        .await?;
    loop {
        let msg = if let Some(resume) = resume {
            let frame = read_json_text(socket).await?;
            let header = resume_frame_header(&frame)?;
            if header.kind == "response" && header.id == Some(id) {
                resume.decode(&frame, id)?
            } else {
                serde_json::from_str(&frame).map_err(|_| malformed_resume_frame())?
            }
        } else {
            read_json(socket).await?
        };
        if msg["type"] == "event" {
            on_event(&msg);
            continue;
        }
        return parse_response(msg, id, method);
    }
}

#[derive(serde::Deserialize)]
struct ResumeFrameHeader<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    id: Option<&'a str>,
}

fn malformed_resume_frame() -> anyhow::Error {
    anyhow::anyhow!("invalid Rex control response during resume hydration")
}

fn resume_frame_header(text: &str) -> Result<ResumeFrameHeader<'_>> {
    serde_json::from_str(text).map_err(|_| malformed_resume_frame())
}

#[derive(Clone, Copy)]
enum ResumeReply {
    Records,
    Action,
}

impl ResumeReply {
    fn for_request(method: &str, payload: &Value) -> Option<Self> {
        let is_resume = |name: &str| name.rsplit('.').next() == Some("program_resume_records");
        match method {
            "block.method" if payload["method"].as_str().is_some_and(is_resume) => {
                Some(Self::Records)
            }
            "client.action" if payload["action"].as_str().is_some_and(is_resume) => {
                Some(Self::Action)
            }
            name if is_resume(name) => Some(Self::Records),
            _ => None,
        }
    }

    fn decode(self, text: &str, id: &str) -> Result<Value> {
        #[derive(serde::Deserialize)]
        struct Reply<T> {
            seq: u64,
            payload: Option<T>,
            error: Option<serde::de::IgnoredAny>,
        }
        #[derive(Default, serde::Deserialize)]
        struct ActionReply {
            result: Option<ResumeRecords>,
            #[serde(default)]
            client_actions: Value,
            ordered_after: Option<String>,
        }

        let (seq, payload, failed) = match self {
            Self::Records => {
                let reply = serde_json::from_str::<Reply<ResumeRecords>>(text)
                    .map_err(|_| malformed_resume_frame())?;
                (
                    reply.seq,
                    json!(reply.payload.unwrap_or_default()),
                    reply.error.is_some(),
                )
            }
            Self::Action => {
                let reply = serde_json::from_str::<Reply<ActionReply>>(text)
                    .map_err(|_| malformed_resume_frame())?;
                let body = reply.payload.unwrap_or_default();
                let mut payload = json!({
                    "client_actions": body.client_actions,
                    "result": body.result.unwrap_or_default()
                });
                if let Some(ordered_after) = body.ordered_after {
                    payload["ordered_after"] = json!(ordered_after);
                }
                (reply.seq, payload, reply.error.is_some())
            }
        };
        Ok(if failed {
            json!({"type":"response","id":id,"seq":seq,
                "error":{"status":400,"code":"resume_unavailable","message":"Rex did not provide resume records"}})
        } else {
            json!({"type":"response","id":id,"seq":seq,"payload":payload})
        })
    }
}

pub(crate) fn parse_response(mut msg: Value, id: &str, method: &str) -> Result<(u64, Value)> {
    ensure!(
        msg["type"] == "response" && msg["id"] == id,
        "unexpected Rex response to {method}"
    );
    let seq = msg["seq"]
        .as_u64()
        .context("response omitted sequence number")?;
    if !msg["error"].is_null() {
        let error = msg["error"].take();
        ensure!(
            msg["payload"].is_null()
                && error["code"].is_string()
                && error["message"].is_string()
                && error["status"].is_i64(),
            "invalid Rex error response to {method}"
        );
        return Err(RequestRejected {
            method: method.to_owned(),
            error,
        }
        .into());
    }
    ensure!(!msg["payload"].is_null(), "{method} returned no payload");
    Ok((seq, msg["payload"].take()))
}

pub(crate) fn ticket_hello(ticket: &Value) -> Result<Vec<u8>> {
    let raw = URL_SAFE_NO_PAD
        .decode(ticket.as_str().context("missing Rex data ticket")?)
        .context("invalid Rex data ticket")?;
    ensure!(raw.len() == 16, "invalid Rex data ticket length");
    let mut hello = Vec::with_capacity(17);
    hello.push(0x01);
    hello.extend(raw);
    Ok(hello)
}

pub(crate) async fn data_handshake(
    path: &Path,
    protocol: &'static str,
    hello: Vec<u8>,
) -> Result<(Socket, Bytes)> {
    let mut data = upgrade(path, "/api/data", protocol).await?;
    let welcome = data_welcome(&mut data, hello).await?;
    Ok((data, welcome))
}

async fn data_welcome(data: &mut Socket, hello: Vec<u8>) -> Result<Bytes> {
    data.send(Message::Binary(hello.into())).await?;
    let Some(Message::Binary(welcome)) = next_message(data).await? else {
        bail!("expected Rex binary data welcome");
    };
    validate_data_welcome(welcome)
}

fn validate_data_welcome(welcome: Bytes) -> Result<Bytes> {
    if let [0x82, reason] = welcome.as_ref() {
        bail!("Rex rejected the data handshake (reason 0x{reason:02x})");
    }
    ensure!(
        welcome.len() == 32 && welcome[0] == 0x81,
        "invalid Rex binary data welcome"
    );
    Ok(welcome)
}

pub(crate) async fn read_json(socket: &mut Socket) -> Result<Value> {
    Ok(serde_json::from_str(&read_json_text(socket).await?)?)
}

async fn read_json_text(socket: &mut Socket) -> Result<Utf8Bytes> {
    match next_message(socket).await? {
        Some(Message::Text(data)) => Ok(data),
        _ => bail!("expected Rex control JSON message"),
    }
}
async fn next_message(socket: &mut Socket) -> Result<Option<Message>> {
    while let Some(msg) = socket.next().await {
        match msg? {
            Message::Ping(_) => socket.flush().await?,
            Message::Pong(_) => (),
            Message::Close(Some(frame))
                if u16::from(frame.code) == 4000 && frame.reason == "block closed" =>
            {
                return Ok(None);
            }
            Message::Close(Some(frame)) if u16::from(frame.code) != 1000 => bail!(
                "Rex closed the connection ({}): {}",
                frame.code,
                frame.reason
            ),
            Message::Close(_) => return Ok(None),
            data => return Ok(Some(data)),
        }
    }
    Ok(None)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn terminal_socket_upgrades_before_the_ticket_arrives() -> Result<()> {
        use tokio::{net::UnixListener, sync::oneshot};
        use tokio_tungstenite::{
            accept_hdr_async,
            tungstenite::{
                handshake::server::{Callback, ErrorResponse, Request, Response},
                http::HeaderValue,
            },
        };

        struct TerminalUpgrade;

        impl Callback for TerminalUpgrade {
            fn on_request(
                self,
                request: &Request,
                mut response: Response,
            ) -> std::result::Result<Response, ErrorResponse> {
                assert_eq!(request.uri().path(), "/api/data");
                response
                    .headers_mut()
                    .insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(TERMINAL));
                Ok(response)
            }
        }

        let directory = tempfile::tempdir()?;
        let path = directory.path().join("terminal.sock");
        let listener = UnixListener::bind(&path)?;
        let (upgraded, waiting) = oneshot::channel();
        let ticket = json!({"ticket": URL_SAFE_NO_PAD.encode([7; 16])});
        let expected = ticket_hello(&ticket["ticket"])?;
        let peer = async {
            let (stream, _) = listener.accept().await?;
            let mut socket = accept_hdr_async(stream, TerminalUpgrade).await?;
            upgraded
                .send(())
                .map_err(|()| anyhow::anyhow!("ticket request dropped"))?;
            let hello = next_message(&mut socket)
                .await?
                .context("missing data hello")?;
            assert_eq!(hello, Message::Binary(expected.into()));
            let mut welcome = [0; 32];
            welcome[0] = 0x81;
            welcome[24] = 1;
            socket
                .send(Message::Binary(welcome.to_vec().into()))
                .await?;
            Ok::<_, anyhow::Error>(())
        };
        let connect = TerminalData::connect(&path, false, async {
            waiting.await?;
            Ok(ticket)
        });
        let (data, ()) = timeout(Duration::from_secs(3), async {
            tokio::try_join!(connect, peer)
        })
        .await??;
        assert_eq!(data.channel_nonce(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn terminal_close_waits_for_peer_disconnect() -> Result<()> {
        use tokio_tungstenite::tungstenite::{Error, protocol::Role};

        let (client, server) = UnixStream::pair()?;
        let mut data = TerminalData {
            socket: TerminalSocket::Local(Box::new(
                Socket::from_raw_socket(client, Role::Client, None).await,
            )),
            compression: false,
            path: PathBuf::new(),
            nonce: 1,
            token: [0; 16],
        };
        let mut peer = Socket::from_raw_socket(server, Role::Server, None).await;
        let close = data.close();
        tokio::pin!(close);
        tokio::select! {
            received = peer.next() => assert!(matches!(received, Some(Ok(Message::Close(_))))),
            _ = &mut close => panic!("terminal closed before the peer received the request"),
        }
        match peer.flush().await {
            Ok(()) | Err(Error::ConnectionClosed) => (),
            Err(error) => return Err(error.into()),
        }
        assert!(
            timeout(Duration::from_millis(50), &mut close)
                .await
                .is_err()
        );
        drop(peer);
        close.await
    }

    #[tokio::test]
    async fn control_acknowledges_a_peer_initiated_close() -> Result<()> {
        use tokio_tungstenite::tungstenite::protocol::{
            CloseFrame, Role, frame::coding::CloseCode,
        };

        let (client, server) = UnixStream::pair()?;
        let mut socket = Socket::from_raw_socket(client, Role::Client, None).await;
        let mut peer = Socket::from_raw_socket(server, Role::Server, None).await;
        let message = Message::Close(Some(CloseFrame {
            code: CloseCode::Away,
            reason: "server shutting down".into(),
        }));
        peer.send(message.clone()).await?;
        assert_eq!(socket.next().await.transpose()?, Some(message.clone()));

        let acknowledge = async move {
            let reply = timeout(Duration::from_secs(1), peer.next()).await?;
            assert_eq!(reply.transpose()?, Some(message));
            anyhow::Ok(())
        };
        tokio::try_join!(close_socket(&mut socket), acknowledge)?;
        Ok(())
    }

    #[test]
    fn synthetic_keys_bypass_server_shortcuts() -> Result<()> {
        let key = json!({"action":"press", "key":"key_l", "mods":"ctrl"});
        let (method, payload) = Input::DirectKey(key.clone()).into_request("s", "b")?;
        assert_eq!(method, "block.event");
        assert_eq!(
            payload,
            json!({"session_id":"s","block_id":"b","event":{"type":"key","payload":key}})
        );
        assert_eq!(Input::Key(key).into_request("s", "b")?.0, "client.key");
        Ok(())
    }

    #[test]
    fn attach_refreshes_only_for_layout_changes_after_its_snapshot() {
        let view = SessionView {
            label: String::new(),
            session_id: "session:x".into(),
            revision: 8,
            active_window_id: None,
            windows: vec![],
        };
        for (seq, revision, session, expected) in [
            (3, 9, "session:x", false),
            (4, 8, "session:x", false),
            (4, 9, "session:y", false),
            (4, 9, "session:x", true),
        ] {
            let event = json!({
                "type": "event", "seq": seq, "payload": {"type":"session_event", "payload": {
                    "session_id": session,
                    "event": {"type":"session_view_changed", "payload":{"revision":revision}}
                }}
            });
            let reply = Reply {
                payload: Value::Null,
                seq: 3,
                changes: vec![ViewChange::from_event(&event).unwrap()],
            };
            assert_eq!(reply.has_newer_view(&view), expected);
        }
    }
}
