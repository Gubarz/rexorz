use super::{
    ResumeReply, Socket, close_socket, parse_response, read_json_text, resume_frame_header,
    revision,
};
use crate::Result;
use crate::error::{Context, bail, ensure};
use crate::prompt::{PerformRequest, PromptAnswer, PromptEvent, PromptRequest};
use futures_util::{FutureExt, SinkExt, StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::{broadcast, mpsc, oneshot},
    time::{self, Instant},
};
use tokio_tungstenite::tungstenite::Message;

enum Outgoing {
    TrackedRequest {
        id: String,
        method: &'static str,
        payload: Value,
        result: TrackedReply,
    },
    Script {
        id: String,
        payload: Value,
        hosts: Vec<ScriptHost>,
        result: oneshot::Sender<Result<Value>>,
    },
    Listen(mpsc::UnboundedSender<PromptEvent>),
    Answer(String, PromptAnswer),
    ListenPerform(mpsc::UnboundedSender<PerformRequest>),
    Performed(String, Value),
    Flush(oneshot::Sender<()>),
    Close(oneshot::Sender<Result<()>>),
}

enum TrackedReply {
    Payload(oneshot::Sender<Result<Value>>),
    Snapshot(oneshot::Sender<Result<(u64, Value)>>),
}

impl TrackedReply {
    fn send(self, result: Result<(u64, Value)>) {
        match self {
            Self::Payload(tx) => {
                let _ = tx.send(result.map(|(_, payload)| payload));
            }
            Self::Snapshot(tx) => {
                let _ = tx.send(result);
            }
        }
    }
}

struct InFlight {
    method: &'static str,
    resume: Option<ResumeReply>,
    reply: TrackedReply,
}

#[derive(Clone)]
pub struct PromptResponder(mpsc::WeakUnboundedSender<Outgoing>);

impl PromptResponder {
    /// Wait until answers already queued on this connection have been written.
    pub async fn flush(&self) -> Result<()> {
        let (reply, written) = oneshot::channel();
        self.0
            .upgrade()
            .context("workspace connection closed")?
            .send(Outgoing::Flush(reply))
            .map_err(|_| crate::error::protocol_error!("workspace connection closed"))?;
        written
            .await
            .context("workspace connection closed before reply")
    }

    pub fn performed(
        &self,
        call_id: String,
        outcome: std::result::Result<Value, (&str, &str)>,
    ) -> Result<()> {
        let payload = match outcome {
            Ok(result) => json!({"call_id":call_id,"result":result}),
            Err((code, message)) => {
                json!({"call_id":call_id,"error":{"code":code,"message":message}})
            }
        };
        self.0
            .upgrade()
            .context("workspace connection closed")?
            .send(Outgoing::Performed(call_id, payload))
            .map_err(|_| crate::error::protocol_error!("workspace connection closed"))
    }

    pub fn reply(&self, call_id: String, answer: PromptAnswer) -> Result<()> {
        self.0
            .upgrade()
            .context("prompt connection closed")?
            .send(Outgoing::Answer(call_id, answer))
            .map_err(|_| crate::error::protocol_error!("prompt connection closed"))
    }
}

enum Incoming {
    Frame(Value),
    ShowingPrompts(bool),
}

#[derive(Debug)]
pub struct TerminalClipboardWrite {
    pub session: String,
    pub block: String,
    content: ClipboardContent,
    builtin_terminal: bool,
    received: std::time::Instant,
}

#[derive(Debug)]
enum ClipboardContent {
    Inline(String),
    Stored { id: u64, bytes: usize },
}

impl TerminalClipboardWrite {
    fn from_event(frame: &Value) -> Option<Self> {
        let envelope = &frame["payload"];
        if frame["type"] != "event" || envelope["type"] != "session_event" {
            return None;
        }
        let session = &envelope["payload"];
        let event = &session["event"];
        let block = &event["payload"];
        if event["type"] != "block_event" || block["name"] != "clipboard_written" {
            return None;
        }
        let data = &block["payload"];
        let content = match data.get("text") {
            Some(text) => {
                let text = text.as_str()?;
                if text.len() > 1024 * 1024
                    || data
                        .get("bytes")
                        .is_some_and(|len| len.as_u64() != Some(text.len() as u64))
                {
                    return None;
                }
                ClipboardContent::Inline(text.to_owned())
            }
            None => {
                let id = data["id"].as_u64().filter(|&id| id != 0)?;
                let bytes = usize::try_from(data["bytes"].as_u64()?).ok()?;
                if !(1..=8 * 1024 * 1024).contains(&bytes) {
                    return None;
                }
                ClipboardContent::Stored { id, bytes }
            }
        };
        Some(Self {
            session: session["session_id"].as_str()?.to_owned(),
            block: block["block_id"].as_str()?.to_owned(),
            content,
            builtin_terminal: block["creator_name"] == "com.superlogical.terminal",
            received: std::time::Instant::now(),
        })
    }
}

/// Subscriptions start at the next live write. Connecting, switching tabs and
/// restoring terminal scrollback must never replay the old clipboard.
#[derive(Clone)]
pub struct TerminalClipboardEvents {
    writes: broadcast::Sender<Arc<TerminalClipboardWrite>>,
    requests: mpsc::WeakUnboundedSender<Outgoing>,
}

impl TerminalClipboardEvents {
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<TerminalClipboardWrite>> {
        self.writes.subscribe()
    }

    pub async fn read(
        &self,
        write: Arc<TerminalClipboardWrite>,
    ) -> Option<(String, std::time::Instant)> {
        let text = match &write.content {
            ClipboardContent::Inline(text) => text.clone(),
            ClipboardContent::Stored { id, bytes } => time::timeout(
                Duration::from_secs(10),
                self.read_stored(&write, *id, *bytes),
            )
            .await
            .ok()??,
        };
        Some((text, write.received))
    }

    async fn read_stored(
        &self,
        write: &TerminalClipboardWrite,
        id: u64,
        bytes: usize,
    ) -> Option<String> {
        let mut text = String::new();
        loop {
            let (result, reply) = oneshot::channel();
            let mut payload = json!({
                "session_id": write.session, "block_id": write.block,
                "args": {"id":id, "offset":text.len(), "max_bytes": 256 * 1024},
            });
            let method = if write.builtin_terminal {
                "com.superlogical.terminal.clipboard_read"
            } else {
                payload["method"] = json!("clipboard_read");
                "block.method"
            };
            self.requests
                .upgrade()?
                .send(Outgoing::TrackedRequest {
                    id: format!("clipboard-{}", uuid::Uuid::new_v4()),
                    method,
                    payload,
                    result: TrackedReply::Payload(result),
                })
                .ok()?;
            let chunk = reply.await.ok()?.ok()?;
            let part = chunk["data"].as_str()?;
            if chunk["id"] != id
                || chunk["total"] != bytes
                || part.is_empty()
                || part.len() > bytes - text.len()
            {
                return None;
            }
            text.push_str(part);
            if chunk["eof"].as_bool()? != (text.len() == bytes) {
                return None;
            }
            if text.len() == bytes {
                return Some(text);
            }
        }
    }
}

/// The socket has one reader and writer. Normal responses stay in sequence with
/// workspace events, while client.reply can pass an action waiting on the user.
pub(crate) struct WorkspaceControl {
    revision: u64,
    send: mpsc::UnboundedSender<Outgoing>,
    recv: mpsc::UnboundedReceiver<Result<Incoming>>,
    pending_error: Option<crate::ApiError>,
    showing_prompts: bool,
    pub(crate) clipboard: TerminalClipboardEvents,
}

impl WorkspaceControl {
    pub(crate) fn new(mut socket: Socket, revision: u64) -> Self {
        let (send, outgoing) = mpsc::unbounded_channel();
        let (incoming, recv) = mpsc::unbounded_channel();
        let (writes, _) = broadcast::channel(4);
        let clipboard = TerminalClipboardEvents {
            writes: writes.clone(),
            requests: send.downgrade(),
        };
        tokio::spawn(async move {
            if let Err(error) = run(&mut socket, revision, outgoing, &incoming, writes).await {
                let _ = incoming.send(Err(error));
            }
        });
        Self {
            revision,
            send,
            recv,
            pending_error: None,
            showing_prompts: false,
            clipboard,
        }
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn enable_prompts(
        &self,
    ) -> Result<(PromptResponder, mpsc::UnboundedReceiver<PromptEvent>)> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.send
            .send(Outgoing::Listen(tx))
            .map_err(|_| crate::error::protocol_error!("workspace closed"))?;
        Ok((PromptResponder(self.send.downgrade()), rx))
    }

    pub(crate) fn enable_perform(
        &self,
    ) -> Result<(PromptResponder, mpsc::UnboundedReceiver<PerformRequest>)> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.send
            .send(Outgoing::ListenPerform(tx))
            .map_err(|_| crate::error::protocol_error!("workspace closed"))?;
        Ok((PromptResponder(self.send.downgrade()), rx))
    }

    pub(crate) fn start_script(
        &self,
        id: u64,
        payload: Value,
        hosts: Vec<ScriptHost>,
    ) -> Result<oneshot::Receiver<Result<Value>>> {
        let (result, completed) = oneshot::channel();
        self.send
            .send(Outgoing::Script {
                id: format!("action-{id}"),
                payload,
                hosts,
                result,
            })
            .map_err(|_| crate::error::protocol_error!("workspace closed"))?;
        Ok(completed)
    }

    pub(crate) fn start_request(
        &self,
        id: String,
        method: &'static str,
        payload: Value,
    ) -> Result<oneshot::Receiver<Result<Value>>> {
        let (result, completed) = oneshot::channel();
        self.send
            .send(Outgoing::TrackedRequest {
                id,
                method,
                payload,
                result: TrackedReply::Payload(result),
            })
            .map_err(|_| crate::error::protocol_error!("workspace closed"))?;
        Ok(completed)
    }

    /// Each read carries the server sequence at which its snapshot was taken.
    /// The socket task consumes its reply even if the caller cancels the refresh.
    pub(crate) fn start_snapshot(
        &self,
        id: u64,
        method: &'static str,
        payload: Value,
    ) -> Result<impl Future<Output = Result<(u64, Value)>> + use<>> {
        let (result, receipt) = oneshot::channel();
        self.send
            .send(Outgoing::TrackedRequest {
                id: format!("snapshot-{id}"),
                method,
                payload,
                result: TrackedReply::Snapshot(result),
            })
            .map_err(|_| crate::error::protocol_error!("workspace closed"))?;
        let deadline = Instant::now() + Duration::from_secs(10);
        Ok(async move {
            time::timeout_at(deadline, receipt)
                .await
                .with_context(|| format!("timed out waiting for {method}"))?
                .with_context(|| format!("disconnected before Rex returned {method}"))?
        })
    }

    pub(crate) fn start_input(
        &self,
        id: u64,
        method: &'static str,
        payload: Value,
    ) -> Result<impl Future<Output = Result<()>> + use<>> {
        let receipt = self.start_request(format!("input-{id}"), method, payload)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        Ok(async move {
            time::timeout_at(deadline, receipt)
                .await
                .with_context(|| format!("timed out waiting for {method}"))?
                .context("disconnected before terminal input was acknowledged")??;
            Ok(())
        })
    }

    fn accept(&mut self, incoming: Incoming) -> Option<Value> {
        match incoming {
            Incoming::Frame(frame) => Some(frame),
            Incoming::ShowingPrompts(show) => {
                self.showing_prompts = show;
                None
            }
        }
    }

    async fn receive(&mut self) -> Result<Option<Value>> {
        if let Some(error) = self.pending_error.take() {
            return Err(error);
        }
        let incoming = self
            .recv
            .recv()
            .await
            .context("workspace control closed")??;
        Ok(self.accept(incoming))
    }

    async fn connection_error(&mut self, on_event: &mut impl FnMut(&Value)) -> crate::ApiError {
        loop {
            match self.receive().await {
                Ok(Some(frame)) => on_event(&frame),
                Ok(None) => (),
                Err(error) => return error,
            }
        }
    }

    pub(crate) async fn next_event(&mut self) -> Result<Value> {
        loop {
            if let Some(frame) = self.receive().await? {
                ensure!(
                    frame["type"] == "event",
                    "unexpected response on idle Rex workspace"
                );
                return Ok(frame);
            }
        }
    }

    pub(crate) fn collect_events(&mut self, mut on_event: impl FnMut(&Value)) {
        if self.pending_error.is_some() {
            return;
        }
        for _ in 0..self.recv.len() {
            match self.recv.try_recv() {
                Ok(Ok(incoming)) => {
                    if let Some(frame) = self.accept(incoming) {
                        on_event(&frame);
                    }
                }
                Ok(Err(error)) => {
                    self.pending_error = Some(error);
                    break;
                }
                Err(_) => break,
            }
        }
    }

    pub(crate) async fn request(
        &mut self,
        id: String,
        method: &'static str,
        mut payload: Value,
        mut on_event: impl FnMut(&Value),
    ) -> Result<(u64, Value)> {
        // Use the same operation key for the replay, with a distinct wire ID so
        // a late first reply can still complete the operation.
        let mut replay = revision::key_creation(self.revision, method, &mut payload)
            .then(|| (format!("{id}-retry"), payload.clone()));
        let replay_at = Instant::now() + Duration::from_secs(5);
        let send = self.send.clone();
        let queue = |id, payload| {
            let (result, response) = oneshot::channel();
            send.send(Outgoing::TrackedRequest {
                id,
                method,
                payload,
                result: TrackedReply::Snapshot(result),
            })
            .ok()?;
            Some(response)
        };
        let Some(first_response) = queue(id, payload) else {
            return Err(self.connection_error(&mut on_event).await);
        };
        let mut responses = FuturesUnordered::new();
        responses.push(first_response);
        // A config action may run for thirty seconds in addition to its human wait.
        let mut remaining = Duration::from_secs(if method == "client.action" { 35 } else { 10 });
        loop {
            // Rex excludes time spent showing the person a prompt from the action deadline.
            let paused = method == "client.action" && self.showing_prompts;
            let start = Instant::now();
            let frame = tokio::select! {
                biased;
                reply = responses.next() => {
                    let Some(Ok(reply)) = reply else {
                        return Err(self.connection_error(&mut on_event).await);
                    };
                    // A rejection of one attempt does not settle the other.
                    if reply.is_err() && !responses.is_empty() {
                        remaining = remaining.saturating_sub(start.elapsed());
                        continue;
                    }
                    // Events read before the reply are already queued in the inbox.
                    self.collect_events(&mut on_event);
                    return reply;
                }
                _ = time::sleep(remaining), if !paused => bail!("timed out waiting for {method}"),
                _ = time::sleep_until(replay_at), if replay.is_some() => {
                    if let Some((id, payload)) = replay.take() && let Some(response) = queue(id, payload) {
                        responses.push(response);
                    }
                    Ok(None)
                }
                frame = self.receive() => frame,
            };
            if !paused {
                remaining = remaining.saturating_sub(start.elapsed());
            }
            match frame {
                Ok(Some(frame)) => on_event(&frame),
                Ok(None) => (),
                Err(error) => {
                    if let Some(Some(Ok(reply))) = responses.next().now_or_never() {
                        self.pending_error = Some(error);
                        return reply;
                    }
                    return Err(error);
                }
            }
        }
    }

    pub(crate) async fn close(&mut self) -> Result<()> {
        let (reply, result) = oneshot::channel();
        if self.send.send(Outgoing::Close(reply)).is_err() {
            return Ok(());
        }
        time::timeout(Duration::from_secs(3), result)
            .await?
            .context("workspace control closed")?
    }
}

#[derive(Default)]
struct Prompts {
    events: Option<mpsc::UnboundedSender<PromptEvent>>,
    deadlines: HashMap<String, Instant>,
    performs: Option<mpsc::UnboundedSender<PerformRequest>>,
    requested_perform: HashMap<String, Instant>,
    replying: HashSet<String>,
}

impl Prompts {
    fn notify(&self, event: PromptEvent) -> bool {
        self.events
            .as_ref()
            .is_some_and(|tx| tx.send(event).is_ok())
    }

    fn end(&mut self, call_id: String, reason: &str) {
        if self.deadlines.remove(&call_id).is_some() {
            self.notify(PromptEvent::Ended {
                call_id,
                reason: reason.into(),
            });
        }
    }

    async fn respond(&mut self, socket: &mut Socket, call_id: &str, payload: Value) -> Result<()> {
        if self.replying.insert(call_id.into()) {
            let id = format!("prompt-{call_id}");
            socket
                .send(Message::text(
                    json!({"type":"request","id":id,"method":"client.reply","payload":payload})
                        .to_string(),
                ))
                .await?;
        }
        Ok(())
    }

    async fn intercept(&mut self, socket: &mut Socket, frame: &Value) -> Result<bool> {
        if frame["type"] == "response" {
            let Some((id, call_id)) = frame["id"]
                .as_str()
                .and_then(|id| id.strip_prefix("prompt-").map(|call| (id, call)))
            else {
                return Ok(false);
            };
            ensure!(
                self.replying.remove(call_id),
                "unexpected prompt acknowledgement"
            );
            match parse_response(frame.clone(), id, "client.reply") {
                Ok(_) => self.end(call_id.into(), "answered"),
                Err(error) => match error.rejection() {
                    Some(rejected) if rejected.code() == "not_found" => {
                        self.end(call_id.into(), "ended")
                    }
                    Some(_) if self.deadlines.contains_key(call_id) => {
                        self.notify(PromptEvent::Error {
                            call_id: call_id.into(),
                            message: error.to_string(),
                        });
                    }
                    Some(_) => (),
                    None => return Err(error),
                },
            }
            return Ok(true);
        }
        let envelope = &frame["payload"];
        if frame["type"] != "event"
            || !matches!(
                envelope["type"].as_str(),
                Some(
                    "client_prompt_requested" | "client_prompt_ended" | "client_perform_requested"
                )
            )
        {
            return Ok(false);
        }
        let payload = &envelope["payload"];
        let id = payload["call_id"]
            .as_str()
            .context("prompt omitted its call ID")?;
        if envelope["type"] == "client_perform_requested" {
            if self.requested_perform.contains_key(id) || self.replying.contains(id) {
                return Ok(true);
            }
            let delivered = self.requested_perform.len() < 64
                && serde_json::from_value::<PerformRequest>(payload.clone())
                    .ok()
                    .is_some_and(|req| {
                        self.performs
                            .as_ref()
                            .is_some_and(|sink| sink.send(req).is_ok())
                    });
            if delivered {
                self.requested_perform
                    .insert(id.into(), Instant::now() + Duration::from_secs(300));
            } else {
                self.respond(socket,id,json!({"call_id":id,"error":{"code":"not_supported","message":"This client cannot perform the action"}})).await?;
            }
        } else if envelope["type"] == "client_prompt_ended" {
            self.end(id.into(), payload["reason"].as_str().unwrap_or("ended"));
        } else if let Ok(req) = PromptRequest::parse(payload, id)
            && let Some(deadline) =
                Instant::now().checked_add(Duration::from_millis(req.timeout_ms))
            && self.notify(PromptEvent::Requested(req))
        {
            self.deadlines.insert(id.into(), deadline);
        } else {
            self.respond(socket, id, json!({"call_id":id,"error":{"code":"not_supported","message":"This client cannot display this prompt"}})).await?;
        }
        Ok(true)
    }
}

mod cross_server;
pub use cross_server::ScriptHost;

fn decode_frame(text: &str, tracked: &HashMap<String, InFlight>) -> Result<Value> {
    if tracked.values().any(|request| request.resume.is_some()) {
        let header = resume_frame_header(text)?;
        if header.kind == "response"
            && let Some(id) = header.id
            && let Some(resume) = tracked.get(id).and_then(|request| request.resume)
        {
            return resume.decode(text, id);
        }
    }
    Ok(serde_json::from_str(text)?)
}

async fn run(
    socket: &mut Socket,
    revision: u64,
    mut outgoing: mpsc::UnboundedReceiver<Outgoing>,
    incoming: &mpsc::UnboundedSender<Result<Incoming>>,
    clipboard: broadcast::Sender<Arc<TerminalClipboardWrite>>,
) -> Result<()> {
    let mut prompts = Prompts::default();
    let mut tracked = HashMap::new();
    let mut routes = cross_server::Routes::default();
    let mut calls = FuturesUnordered::new();
    let mut pending_calls = HashSet::new();
    loop {
        let showing = !prompts.deadlines.is_empty();
        let deadline = prompts
            .deadlines
            .values()
            .chain(prompts.requested_perform.values())
            .min()
            .copied();
        tokio::select! {
            frame = read_json_text(socket) => {
                let frame = decode_frame(&frame?, &tracked)?;
                if frame["type"]=="response" && let Some(id)=frame["id"].as_str() && let Some(InFlight{method,reply,..})=tracked.remove(id) {
                    if method == "client.action" { routes.end(id); }
                    let id=id.to_owned();
                    let result=parse_response(frame, &id, method);
                    if let Err(error)=&result && !error.rejection().is_some() { bail!("{error:#}"); }
                    reply.send(result);
                    continue;
                }
                if clipboard.receiver_count() != 0 && let Some(write) = TerminalClipboardWrite::from_event(&frame) {
                    let _ = clipboard.send(Arc::new(write));
                    continue;
                }
                let event = &frame["payload"];
                if frame["type"] == "event" && event["type"] == "client_call_requested" {
                    let call = &event["payload"];
                    let Some(id) = call["call_id"].as_str() else { continue };
                    if pending_calls.contains(id) || prompts.replying.contains(id) { continue; }
                    match routes.call(call, pending_calls.len()) {
                        Ok(call) => {
                            pending_calls.insert(id.to_owned());
                            calls.push(call.run());
                        }
                        Err(error) => prompts.respond(socket, id, error).await?,
                    }
                    continue;
                }
                if !prompts.intercept(socket, &frame).await?
                    && frame["type"] != "response"
                    && incoming.send(Ok(Incoming::Frame(frame))).is_err()
                {
                    return close_socket(socket).await;
                }
            }
            Some((id, route, response)) = calls.next(), if !calls.is_empty() => {
                pending_calls.remove(&id);
                if routes.contains(&route) {
                    prompts.respond(socket, &id, response).await?;
                }
            }
            command = outgoing.recv() => match command {
                Some(Outgoing::Listen(events)) => prompts.events = Some(events),
                Some(Outgoing::ListenPerform(events)) => prompts.performs = Some(events),
                Some(Outgoing::Flush(reply)) => { let _ = reply.send(()); }
                Some(Outgoing::Performed(id,payload)) => {
                    if prompts.requested_perform.remove(&id).is_some() {prompts.respond(socket,&id,payload).await?;}
                }
                Some(Outgoing::Answer(id, answer)) => {
                    if prompts.deadlines.contains_key(&id) {
                        let payload = json!({"call_id":id, "result":answer.payload()});
                        prompts.respond(socket, &id, payload).await?;
                    }
                }
                Some(Outgoing::TrackedRequest{id,method,mut payload,result}) => {
                    if let Err(error) = revision::prepare(revision, method, &mut payload) {
                        result.send(Err(error));
                        continue;
                    }
                    tracked.retain(|id, request| {
                        let open = match &request.reply {
                            TrackedReply::Payload(tx) => !tx.is_closed(),
                            TrackedReply::Snapshot(tx) => !tx.is_closed(),
                        };
                        if !open && request.method == "client.action" {
                            routes.end(id);
                        }
                        open || request.resume.is_some()
                    });
                    let resume = ResumeReply::for_request(method, &payload);
                    let frame=json!({"type":"request","id":id,"method":method,"payload":payload});
                    socket.send(Message::text(frame.to_string())).await?;
                    tracked.insert(id, InFlight { method, resume, reply: result });
                }
                Some(Outgoing::Script { id, mut payload, hosts, result }) => {
                    let method = "client.action";
                    if let Err(error) = revision::prepare(revision, method, &mut payload) {
                        let _ = result.send(Err(error));
                        continue;
                    }
                    let resume = ResumeReply::for_request(method, &payload);
                    routes.advertise(&id, hosts, &mut payload);
                    let frame = json!({"type":"request","id":id,"method":method,"payload":payload});
                    socket.send(Message::text(frame.to_string())).await?;
                    tracked.insert(id, InFlight { method, resume, reply: TrackedReply::Payload(result) });
                }
                Some(Outgoing::Close(reply)) => { let _ = reply.send(close_socket(socket).await); return Ok(()) },
                None => return close_socket(socket).await,
            },
            _ = async { match deadline { Some(t) => time::sleep_until(t).await, None => std::future::pending().await } } => {
                let now = Instant::now();
                let expired: Vec<_> = prompts.deadlines.iter().filter(|(_,at)| **at<=now).map(|(id,_)|id.clone()).collect();
                for id in expired { prompts.end(id,"timeout"); }
                prompts.requested_perform.retain(|_, expires| *expires > now);
            }
        }
        let still_showing = !prompts.deadlines.is_empty();
        if showing != still_showing
            && incoming
                .send(Ok(Incoming::ShowingPrompts(still_showing)))
                .is_err()
        {
            return close_socket(socket).await;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::connection::read_json;
    use tokio::net::UnixStream;
    use tokio_tungstenite::tungstenite::protocol::Role;

    async fn socket_pair(revision: u64) -> Result<(WorkspaceControl, Socket)> {
        let (left, right) = UnixStream::pair()?;
        let client = Socket::from_raw_socket(left, Role::Client, None).await;
        let server = Socket::from_raw_socket(right, Role::Server, None).await;
        Ok((WorkspaceControl::new(client, revision), server))
    }

    #[tokio::test]
    async fn stored_clipboard_requires_the_complete_original_write() -> Result<()> {
        let (control, mut server) = socket_pair(revision::MAX).await?;
        let mut writes = control.clipboard.subscribe();
        let event = json!({
            "type":"event","payload":{"type":"session_event","payload":{
                "session_id":"s","event":{"type":"block_event","payload":{
                    "creator_name":"com.superlogical.terminal","block_id":"b",
                    "name":"clipboard_written","payload":{"id":7,"bytes":3}
                }}
            }}
        });
        server.send(Message::text(event.to_string())).await?;
        let write = time::timeout(Duration::from_secs(2), writes.recv())
            .await?
            .unwrap();
        for (last, expected) in [
            (json!({"id":7,"total":3,"data":"x","eof":true}), Some("λx")),
            (json!({"id":8,"total":3,"data":"x","eof":true}), None),
            (json!({"id":7,"total":4,"data":"x","eof":true}), None),
            (json!({"id":7,"total":3,"data":"","eof":false}), None),
            (json!({"id":7,"total":3,"data":"xy","eof":true}), None),
            (json!({"id":7,"total":3,"data":"x","eof":false}), None),
        ] {
            let peer = async {
                for (offset, chunk) in [
                    (0, json!({"id":7,"total":3,"data":"λ","eof":false})),
                    (2, last),
                ] {
                    let request = read_json(&mut server).await?;
                    assert_eq!(
                        request["method"],
                        "com.superlogical.terminal.clipboard_read"
                    );
                    let payload = &request["payload"];
                    assert_eq!(payload["session_id"], "s");
                    assert_eq!(payload["block_id"], "b");
                    assert_eq!(payload["args"]["id"], 7);
                    assert_eq!(payload["args"]["offset"], offset);
                    let frame =
                        json!({"type":"response","id":request["id"],"seq":1,"payload":chunk});
                    server.send(Message::text(frame.to_string())).await?;
                }
                Ok::<_, crate::ApiError>(())
            };
            let (result, served) = time::timeout(Duration::from_secs(2), async {
                tokio::join!(control.clipboard.read(write.clone()), peer)
            })
            .await?;
            served?;
            assert_eq!(result.as_ref().map(|(text, _)| text.as_str()), expected);
        }
        Ok(())
    }

    #[tokio::test]
    async fn revision_zero_rejects_an_unsupported_request_without_closing_control() -> Result<()> {
        let (control, mut server) = socket_pair(0).await?;
        let rejected = control.start_snapshot(1, "com.superlogical.terminal.input", json!({}))?;
        let error = time::timeout(Duration::from_secs(2), rejected)
            .await?
            .unwrap_err();
        assert_eq!(
            error.rejection().map(|rejected| rejected.code()),
            Some("revision_too_low")
        );

        let response = control.start_snapshot(
            2,
            "session.new_split",
            json!({"anchor_id":"block:test","direction":"horizontal"}),
        )?;
        let request = time::timeout(Duration::from_secs(2), read_json(&mut server)).await??;
        assert_eq!(request["method"], "session.new_split");
        assert_eq!(request["payload"]["anchor_block_id"], "block:test");
        assert!(request["payload"].get("anchor_id").is_none());
        server
            .send(Message::text(
                json!({
                    "type":"response", "id":request["id"], "seq":1,
                    "payload":{"block_ids":["block:created"]},
                })
                .to_string(),
            ))
            .await?;
        assert_eq!(
            time::timeout(Duration::from_secs(2), response).await??.1,
            json!({"block_ids":["block:created"]})
        );
        Ok(())
    }

    #[tokio::test]
    async fn routed_resume_replies_discard_arguments_and_keep_client_actions() -> Result<()> {
        let (control, mut server) = socket_pair(revision::MAX).await?;
        let response = control.start_script(
            1,
            json!({"action":"com.superlogical.terminal.program_resume_records"}),
            Vec::new(),
        )?;
        let request = read_json(&mut server).await?;
        let actions = json!([{"action":"client.font.increase"}]);
        server
            .send(Message::text(json!({
                "type":"response","id":request["id"],"seq":1,
                "payload":{
                    "result":{"records":[{"program":null,"trusted":true,"command":["fixture-secret"]}]},
                    "client_actions":actions,
                    "ordered_after":"key-1"
                }
            }).to_string()))
            .await?;
        let result = time::timeout(Duration::from_secs(2), response).await???;
        assert_eq!(result["client_actions"], actions);
        assert_eq!(result["ordered_after"], "key-1");
        assert_eq!(result["result"]["records"][0]["trusted"], true);
        assert!(!result.to_string().contains("fixture-secret"));

        let records = control.start_snapshot(
            2,
            "block.method",
            json!({"method":"program_resume_records"}),
        )?;
        let request = read_json(&mut server).await?;
        server
            .send(Message::text(
                json!({
                    "type":"response","id":request["id"],"seq":2,"payload":null
                })
                .to_string(),
            ))
            .await?;
        assert_eq!(
            time::timeout(Duration::from_secs(2), records).await??,
            (2, json!({"records":[]}))
        );
        let records = control.start_snapshot(
            3,
            "com.superlogical.terminal.program_resume_records",
            json!({}),
        )?;
        let request = read_json(&mut server).await?;
        server
            .send(Message::text(
                json!({
                    "type":"response","id":request["id"],"seq":3
                })
                .to_string(),
            ))
            .await?;
        assert_eq!(
            time::timeout(Duration::from_secs(2), records).await??,
            (3, json!({"records":[]}))
        );
        Ok(())
    }

    #[tokio::test]
    async fn delayed_creation_replays_once_with_the_same_key() -> Result<()> {
        let (mut control, mut server) = socket_pair(revision::IDEMPOTENT_CREATION).await?;
        let create = control.request("create".into(), "session.create", json!({}), |_| {});
        let peer = async {
            let first = read_json(&mut server).await?;
            let retry = read_json(&mut server).await?;
            assert_ne!(first["id"], retry["id"]);
            assert_eq!(first["payload"], retry["payload"]);
            assert!(
                first["payload"]["idempotency_key"]
                    .as_str()
                    .is_some_and(|key| !key.is_empty())
            );
            let reply =
                json!({"type":"response","id":retry["id"],"seq":7,"payload":{"session_id":"new"}});
            server.send(Message::text(reply.to_string())).await?;
            Ok::<_, crate::ApiError>(())
        };
        let ((_, reply), ()) = time::timeout(Duration::from_secs(9), async {
            tokio::try_join!(create, peer)
        })
        .await??;
        assert_eq!(reply["session_id"], "new");
        Ok(())
    }

    #[tokio::test]
    async fn request_keeps_reply_and_connection_error_in_order() -> Result<()> {
        for answered in [true, false] {
            let (send, mut outgoing) = mpsc::unbounded_channel();
            let (incoming, recv) = mpsc::unbounded_channel();
            let mut control = WorkspaceControl {
                clipboard: TerminalClipboardEvents {
                    writes: broadcast::channel(4).0,
                    requests: send.downgrade(),
                },
                send,
                recv,
                revision: revision::MAX,
                pending_error: None,
                showing_prompts: false,
            };
            let event = json!({"type":"event","seq":1});
            let (reply, ()) = time::timeout(Duration::from_secs(2), async {
                tokio::join!(
                    control.request("test".into(), "session.view", json!({}), |frame| {
                        assert_eq!(frame, &event);
                    }),
                    async {
                        let Some(Outgoing::TrackedRequest {
                            result: TrackedReply::Snapshot(result),
                            ..
                        }) = outgoing.recv().await
                        else {
                            panic!("expected a snapshot request");
                        };
                        incoming.send(Ok(Incoming::Frame(event.clone()))).unwrap();
                        if answered {
                            result.send(Ok((2, json!({"windows":[]})))).unwrap();
                        } else {
                            drop(result);
                            tokio::task::yield_now().await;
                        }
                        incoming
                            .send(Err(crate::error::protocol_error!("socket read failed")))
                            .unwrap();
                    }
                )
            })
            .await?;
            if answered {
                assert_eq!(reply?, (2, json!({"windows":[]})));
                assert_eq!(
                    control.next_event().await.unwrap_err().to_string(),
                    "socket read failed"
                );
            } else {
                assert_eq!(reply.unwrap_err().to_string(), "socket read failed");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_perform_request_leaves_the_original_pending() -> Result<()> {
        let (client, _server) = UnixStream::pair()?;
        let mut socket = Socket::from_raw_socket(client, Role::Client, None).await;
        let (performs, mut received) = mpsc::unbounded_channel();
        let mut prompts = Prompts {
            performs: Some(performs),
            ..Prompts::default()
        };
        let frame = json!({"type":"event","payload":{"type":"client_perform_requested","payload":{
            "call_id":"call","action":"show","requester":{"principal":{}}
        }}});
        assert!(prompts.intercept(&mut socket, &frame).await?);
        assert!(prompts.intercept(&mut socket, &frame).await?);
        assert_eq!(
            received
                .try_recv()
                .map_err(|_| crate::ApiError::Closed)?
                .call_id,
            "call"
        );
        assert!(received.try_recv().is_err());
        assert!(prompts.requested_perform.contains_key("call"));
        assert!(!prompts.replying.contains("call"));
        Ok(())
    }

    #[tokio::test]
    async fn closing_the_socket_releases_all_outstanding_snapshots() -> Result<()> {
        let (mut control, mut server) = socket_pair(revision::MAX).await?;
        time::timeout(Duration::from_secs(2), async {
            let first = control.start_snapshot(1, "session.view", json!({}))?;
            let second = control.start_snapshot(2, "title", json!({}))?;
            assert_eq!(read_json(&mut server).await?["id"], "snapshot-1");
            assert_eq!(read_json(&mut server).await?["id"], "snapshot-2");
            drop(server);
            for (receipt, method) in [(first, "session.view"), (second, "title")] {
                assert_eq!(
                    receipt.await.unwrap_err().to_string(),
                    format!("disconnected before Rex returned {method}")
                );
            }
            assert!(control.next_event().await.is_err());
            assert!(control.start_snapshot(3, "title", json!({})).is_err());
            Ok::<_, crate::ApiError>(())
        })
        .await?
    }

    #[tokio::test]
    async fn late_rpc_response_does_not_interrupt_the_next_request() -> Result<()> {
        let (mut control, mut server) = socket_pair(revision::MAX).await?;
        time::timeout(Duration::from_secs(2), async {
            {
                let cancelled = control.request("first".into(), "view", json!({}), |_| {});
                tokio::pin!(cancelled);
                tokio::select! {
                    frame = read_json(&mut server) => assert_eq!(frame?["id"], "first"),
                    _ = &mut cancelled => bail!("request completed before a response"),
                }
            }
            let fixture = async {
                assert_eq!(read_json(&mut server).await?["id"], "second");
                for frame in [
                    json!({"type":"response","id":"first","seq":1,"payload":{}}),
                    json!({"type":"event","seq":2,"payload":{"type":"keymap_changed"}}),
                    json!({"type":"response","id":"second","seq":3,"payload":{"ready":true}}),
                ] {
                    server.send(Message::text(frame.to_string())).await?;
                }
                Ok::<_, crate::ApiError>(())
            };
            let mut events = Vec::new();
            let reply = control.request("second".into(), "view", json!({}), |event| {
                events.push(event["seq"].clone());
            });
            let (_, reply) = tokio::try_join!(fixture, reply)?;
            assert_eq!(reply, (3, json!({"ready":true})));
            assert_eq!(events, [json!(2)]);
            Ok::<_, crate::ApiError>(())
        })
        .await?
    }

    #[tokio::test]
    async fn parallel_snapshots_keep_their_sequences_errors_and_interleaved_events() -> Result<()> {
        let (mut control, mut server) = socket_pair(revision::MAX).await?;
        time::timeout(Duration::from_secs(2), async {
            let first = control.start_snapshot(1, "title", json!({}))?;
            let second = control.start_snapshot(2, "pwd", json!({}))?;
            drop(control.start_snapshot(3, "process", json!({}))?);
            for method in ["title", "pwd", "process"] {
                assert_eq!(read_json(&mut server).await?["method"], method);
            }
            for frame in [
                json!({"type":"response","id":"snapshot-3","seq":4,"payload":{}}),
                json!({"type":"response","id":"snapshot-2","seq":5,
                    "error":{"code":"block_not_found","message":"closed","status":404}}),
                json!({"type":"event","seq":6,"payload":{"type":"keymap_changed"}}),
                json!({"type":"response","id":"snapshot-1","seq":7,"payload":{"title":"kept"}}),
            ] {
                server.send(Message::text(frame.to_string())).await?;
            }
            assert_eq!(first.await?, (7, json!({"title":"kept"})));
            let rejected = second.await.unwrap_err();
            assert_eq!(
                rejected.rejection().map(|rejected| rejected.code()),
                Some("block_not_found")
            );
            assert_eq!(control.next_event().await?["seq"], 6);
            Ok::<_, crate::ApiError>(())
        })
        .await?
    }

    #[tokio::test]
    async fn ordered_input_can_arrive_before_the_first_acknowledgement() -> Result<()> {
        let (mut control, mut server) = socket_pair(revision::MAX).await?;
        time::timeout(Duration::from_secs(2), async {
            let pressed = control.start_input(1, "client.key", json!({"action":"press"}))?;
            let released = control.start_input(2, "client.key", json!({"action":"release"}))?;
            let press = read_json(&mut server).await?;
            let release = read_json(&mut server).await?;
            assert_eq!(press["payload"]["action"], "press");
            assert_eq!(release["payload"]["action"], "release");

            // Normal workspace events can arrive while input replies are pending.
            let event = json!({"type":"event","seq":1,"payload":{"type":"keymap_changed"}});
            server.send(Message::text(event.to_string())).await?;
            assert_eq!(control.next_event().await?, event);
            let reply = json!({"type":"response","id":release["id"],"seq":2,"payload":{}});
            server.send(Message::text(reply.to_string())).await?;
            released.await?;
            let error = json!({"type":"response","id":press["id"],"seq":3,
                "error":{"code":"denied","message":"rejected","status":409}});
            server.send(Message::text(error.to_string())).await?;
            assert!(pressed.await.unwrap_err().rejection().is_some());
            Ok::<_, crate::ApiError>(())
        })
        .await?
    }
}
