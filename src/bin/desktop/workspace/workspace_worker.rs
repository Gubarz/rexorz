mod client_scripts;
mod custom_actions;
use crate::workspace::workspace_keys::keymap_request;
use anyhow::{Context, Result};
pub(crate) use custom_actions::Run as CustomActionRun;
use futures_util::{
    StreamExt,
    future::Either,
    stream::{FuturesOrdered, FuturesUnordered},
};
use rex_api::{
    ApiError, Result as ApiResult,
    connection::{Input, PromptResponder, ScriptHost, TerminalData},
    prompt::{PerformRequest, PromptAnswer, PromptEvent},
    workspace::{
        ActionPane, BlockEvent, DesktopNotification, FocusTarget, Workspace, WorkspaceAction,
        WorkspaceState,
        queries::{
            BlockMenu, BlockShortcuts, QueryReceipt, ServerDiagnostics, TargetCompletions,
            TargetResolution,
        },
    },
};
use std::{
    collections::{HashMap, VecDeque},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time,
};

type DataReply = oneshot::Sender<ApiResult<Delivery>>;
pub(crate) const MAX_PENDING_INPUTS: usize = 64;
struct Delivery {
    data: Option<TerminalData>,
    release: Option<(String, String)>,
    actor: mpsc::WeakUnboundedSender<Command>,
}

impl Drop for Delivery {
    fn drop(&mut self) {
        // A pane may close after a send succeeds and before it picks up the reply.
        if let Some(data) = self.data.take()
            && let Some(sender) = self.actor.upgrade()
        {
            let command = match self.release.take() {
                Some(target) => Command::Release {
                    target,
                    abandoned: Some(Box::new(data)),
                    reply: None,
                },
                None => Command::CloseData(Box::new(data)),
            };
            let _ = sender.send(command);
        }
    }
}

type QueryReply<T> = oneshot::Sender<ApiResult<QueryReceipt<T>>>;

enum Command {
    BlockShortcuts {
        session: String,
        block: String,
        reply: QueryReply<BlockShortcuts>,
    },
    BlockMenu {
        session: String,
        block: String,
        col: u16,
        row: u16,
        reply: QueryReply<BlockMenu>,
    },
    ServerDiagnostics(QueryReply<ServerDiagnostics>),
    CompleteTarget(String, QueryReply<TargetCompletions>),
    ResolveTarget(String, QueryReply<TargetResolution>),
    SetClientLabel(String),
    SetClientScripts(Vec<(String, String)>, oneshot::Sender<Result<()>>),
    SetUndoCloseSeconds(u64),
    Action(
        WorkspaceAction,
        Option<Box<PerformRequest>>,
        Vec<ScriptHost>,
        Option<u64>,
    ),
    DragGeometry {
        action: WorkspaceAction,
        request: u64,
    },
    TearOutPane {
        session: String,
        window: String,
        block: String,
    },
    SelectFocus {
        session: String,
        target: FocusTarget,
        request: u64,
    },
    FocusReceipt {
        request: u64,
        outcome: ApiResult<()>,
    },
    Disown(String, String),
    CustomAction(Box<CustomActionRun>, oneshot::Sender<Result<ActionPane>>),
    CustomActionCaptured(Box<custom_actions::Captured>),
    ScriptFinished {
        id: u64,
        call_id: Option<String>,
        result: ApiResult<serde_json::Value>,
    },
    Open(String, String, DataReply),
    Opened {
        key: (String, String),
        reply: DataReply,
        result: ApiResult<Box<TerminalData>>,
        prefetched: bool,
    },
    Replace(String, String, DataReply),
    CheckControl(oneshot::Sender<ApiResult<()>>),
    CloseData(Box<TerminalData>),
    Input(String, String, Input, oneshot::Sender<ApiResult<()>>),
    StartupClaim(ApiResult<()>),
    Release {
        target: (String, String),
        abandoned: Option<Box<TerminalData>>,
        reply: Option<oneshot::Sender<ApiResult<()>>>,
    },
}

/// All commands in one window share a control identity and one ordered queue.
/// A new bootstrap supplies a new handle even when Rex recovers the same session.
#[derive(Clone)]
pub struct WorkspaceCommands(
    mpsc::UnboundedSender<Command>,
    Option<PromptResponder>,
    PromptResponder,
    rex_api::connection::TerminalClipboardEvents,
    Arc<AtomicU64>,
    Arc<tokio::sync::Notify>,
    watch::Receiver<String>,
);

impl WorkspaceCommands {
    pub(super) fn same_connection(&self, other: &Self) -> bool {
        self.0.same_channel(&other.0)
    }

    pub(crate) fn set_client_label(&self, label: &str) {
        let _ = self.enqueue(Command::SetClientLabel(label.trim().to_owned()));
    }

    pub(crate) fn set_undo_close_seconds(&self, seconds: u64) {
        let _ = self.enqueue(Command::SetUndoCloseSeconds(seconds));
    }

    pub fn received_snapshot(&self) {
        self.5.notify_one();
    }

    pub fn clipboard_events(&self) -> rex_api::connection::TerminalClipboardEvents {
        self.3.clone()
    }

    fn enqueue(&self, command: Command) -> Result<()> {
        self.0
            .send(command)
            .map_err(|_| anyhow::anyhow!("Rex workspace connection closed"))
    }

    pub fn reply_prompt(&self, call_id: String, answer: PromptAnswer) -> Result<()> {
        Ok(self
            .1
            .as_ref()
            .context("This window cannot answer prompts")?
            .reply(call_id, answer)?)
    }

    pub fn reply_perform(
        &self,
        call_id: String,
        outcome: Result<serde_json::Value, (&str, &str)>,
    ) -> Result<()> {
        Ok(self.2.performed(call_id, outcome)?)
    }
    pub async fn flush_replies(&self) -> Result<()> {
        Ok(self.2.flush().await?)
    }

    pub async fn closed(&self) {
        self.0.closed().await
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    pub fn perform_action(&self, request: PerformRequest, action: WorkspaceAction) -> Result<()> {
        self.enqueue(Command::Action(
            action,
            Some(Box::new(request)),
            Vec::new(),
            None,
        ))
    }
    pub fn send(&self, action: WorkspaceAction) -> Result<()> {
        self.send_with_hosts(action, Vec::new())
    }

    pub fn send_with_hosts(&self, action: WorkspaceAction, hosts: Vec<ScriptHost>) -> Result<()> {
        self.enqueue(Command::Action(action, None, hosts, None))
    }

    pub fn restore_navigation(
        &self,
        action: WorkspaceAction,
        request: Option<PerformRequest>,
        token: u64,
    ) -> Result<()> {
        self.enqueue(Command::Action(
            action,
            request.map(Box::new),
            Vec::new(),
            Some(token),
        ))
    }

    pub fn tear_out_pane(&self, session: String, window: String, block: String) -> Result<()> {
        self.enqueue(Command::TearOutPane {
            session,
            window,
            block,
        })
    }

    pub fn send_drag_geometry(&self, action: WorkspaceAction) -> Result<u64> {
        anyhow::ensure!(
            matches!(
                action,
                WorkspaceAction::ResizeFloating { .. }
                    | WorkspaceAction::ResizeSplit { .. }
                    | WorkspaceAction::Layout(
                        rex_api::workspace::LayoutAction::TransposeSplit { .. }
                    )
            ),
            "Expected a floating pane or split resize"
        );
        let request = self.4.fetch_add(1, Ordering::Relaxed);
        self.enqueue(Command::DragGeometry { action, request })?;
        Ok(request)
    }

    pub fn select_focus(&self, session: String, target: FocusTarget, request: u64) -> Result<()> {
        self.enqueue(Command::SelectFocus {
            session,
            target,
            request,
        })
    }

    pub fn disown_terminal(&self, session: &str, block: &str) -> Result<()> {
        self.enqueue(Command::Disown(session.into(), block.into()))
    }

    async fn request<T, E>(
        &self,
        build: impl FnOnce(oneshot::Sender<Result<T, E>>) -> Command,
    ) -> Result<T, E>
    where
        E: From<ApiError>,
    {
        let (reply, result) = oneshot::channel();
        self.0.send(build(reply)).map_err(|_| ApiError::Closed)?;
        result.await.map_err(ApiError::from)?
    }

    pub async fn run_custom_action(&self, run: CustomActionRun) -> Result<ActionPane> {
        self.request(|reply| Command::CustomAction(Box::new(run), reply))
            .await
    }

    pub async fn open_terminal(&self, session: String, block: String) -> ApiResult<TerminalData> {
        self.request(|reply| Command::Open(session, block, reply))
            .await?
            .data
            .take()
            .ok_or_else(|| ApiError::Protocol("terminal stream already received".into()))
    }

    pub async fn replace_terminal(&self, session: &str, block: &str) -> ApiResult<TerminalData> {
        self.request(|reply| Command::Replace(session.into(), block.into(), reply))
            .await?
            .data
            .take()
            .ok_or_else(|| ApiError::Protocol("terminal stream already received".into()))
    }

    pub async fn block_shortcuts(
        &self,
        session: String,
        block: String,
    ) -> ApiResult<BlockShortcuts> {
        self.request(|reply| Command::BlockShortcuts {
            session,
            block,
            reply,
        })
        .await?
        .await
    }

    pub async fn block_menu(
        &self,
        session: String,
        block: String,
        col: u16,
        row: u16,
    ) -> ApiResult<BlockMenu> {
        self.request(|reply| Command::BlockMenu {
            session,
            block,
            col,
            row,
            reply,
        })
        .await?
        .await
    }

    pub async fn server_diagnostics(&self) -> ApiResult<ServerDiagnostics> {
        self.request(Command::ServerDiagnostics).await?.await
    }

    pub async fn complete_target(&self, prefix: String) -> ApiResult<TargetCompletions> {
        self.request(|reply| Command::CompleteTarget(prefix, reply))
            .await?
            .await
    }

    pub async fn resolve_target(&self, query: String) -> ApiResult<TargetResolution> {
        self.request(|reply| Command::ResolveTarget(query, reply))
            .await?
            .await
    }

    pub async fn check_control(&self) -> ApiResult<()> {
        self.request(Command::CheckControl).await
    }

    pub fn terminal_input(
        &self,
        session: &str,
        block: &str,
        input: Input,
    ) -> impl Future<Output = ApiResult<()>> + use<> {
        let (reply, receipt) = oneshot::channel();
        let sent = self
            .0
            .send(Command::Input(session.into(), block.into(), input, reply));
        async move {
            sent.map_err(|_| ApiError::Closed)?;
            receipt.await?
        }
    }

    pub async fn release_terminal(&self, session: &str, block: &str) -> ApiResult<()> {
        self.request(|reply| Command::Release {
            target: (session.into(), block.into()),
            abandoned: None,
            reply: Some(reply),
        })
        .await
    }
}

pub enum WorkspaceUpdate {
    Connected {
        state: Arc<WorkspaceState>,
        commands: WorkspaceCommands,
    },
    Snapshot(Arc<WorkspaceState>),
    Notifications(Vec<DesktopNotification>),
    BlockEvents(Vec<BlockEvent>),
    SplitRatioOverridden,
    CustomActionDelivered(String),
    PaneTornOut(String),
    LocalTabCreated(String),
    FocusSettled {
        request: u64,
    },
    NavigationSettled {
        token: u64,
        restored: bool,
    },
    GeometrySettled {
        request: u64,
    },
    ConfigReloadFinished {
        call_id: String,
        outcome: Result<(), String>,
    },
    ClientActions(Vec<(String, serde_json::Value)>),
    Prompt(PromptEvent),
    Perform(PerformRequest),
    Connecting(String),
    Error(String),
    Disconnected(String),
}

pub struct WorkspaceWorker {
    stop: watch::Sender<bool>,
    updates: async_channel::Sender<WorkspaceUpdate>,
}

pub(crate) type WorkspaceStartup = (WorkspaceWorker, async_channel::Receiver<WorkspaceUpdate>);

pub(crate) enum PinnedTab {
    Detached(String),
    QuickTerminal(String),
}

#[derive(Default)]
pub(crate) struct WorkspaceLaunch {
    pub preset: crate::config::preferences::KeybindPreset,
    pub autostart: bool,
    pub remote: bool,
    pub pinned_tab: Option<PinnedTab>,
    pub restore_session: Option<String>,
}

impl WorkspaceWorker {
    pub fn start(
        socket: PathBuf,
        session: Option<String>,
        read_only: bool,
        launch: WorkspaceLaunch,
    ) -> Result<WorkspaceStartup> {
        Self::start_after(socket, session, read_only, launch, None)
    }

    pub fn start_after(
        socket: PathBuf,
        session: Option<String>,
        read_only: bool,
        launch: WorkspaceLaunch,
        startup: Option<rex_client::remote::reconnect::SshStartup>,
    ) -> Result<WorkspaceStartup> {
        let (updates, receiver) = async_channel::bounded(8);
        let (stop, stopping) = watch::channel(false);
        let writer = updates.clone();
        crate::platform::runtime::shared()?.spawn(async move {
            if let Some(startup) = startup {
                let mut ready = stopping.clone();
                match tokio::select! {
                    _ = ready.wait_for(|stop| *stop) => return,
                    connected = rex_client::remote::reconnect::wait_ssh_start(startup, |detail| {
                        let _ = writer.try_send(WorkspaceUpdate::Connecting(detail.to_owned()));
                    }) => connected,
                } {
                    Ok(_) => (),
                    Err(error) => {
                        let _ = writer
                            .send(WorkspaceUpdate::Disconnected(format!("{error:#}")))
                            .await;
                        return;
                    }
                }
            }
            Box::pin(maintain(
                socket, session, read_only, launch, &writer, stopping,
            ))
            .await;
            writer.close();
        });
        Ok((Self { stop, updates }, receiver))
    }
}

impl Drop for WorkspaceWorker {
    fn drop(&mut self) {
        self.stop.send_replace(true);
        // Wake a full snapshot queue even if GPUI has stopped dispatching.
        self.updates.close();
    }
}

async fn load_keymap(
    preset: crate::config::preferences::KeybindPreset,
    updates: &async_channel::Sender<WorkspaceUpdate>,
) -> Result<serde_json::Value, tokio::task::JoinError> {
    let mut keymap = keymap_request(preset);
    match tokio::task::spawn_blocking(crate::config::shortcuts::load).await? {
        Ok(overrides) => keymap["overrides"] = overrides,
        Err(error) => {
            let _ = updates
                .send(WorkspaceUpdate::Error(format!(
                    "Read recorded shortcuts: {error:#}"
                )))
                .await;
        }
    }
    Ok(keymap)
}

async fn maintain(
    socket: PathBuf,
    mut preferred_session: Option<String>,
    read_only: bool,
    mut launch: WorkspaceLaunch,
    updates: &async_channel::Sender<WorkspaceUpdate>,
    mut stopping: watch::Receiver<bool>,
) {
    const MIN_RETRY: Duration = Duration::from_millis(250);
    let mut retry = MIN_RETRY;
    let mut client_scripts = client_scripts::Registration::default();
    let mut connected_before = false;
    let mut last_error = None;
    let mut start_error = None;
    let missing_server = |error: &ApiError| {
        matches!(
            error.io_kind(),
            Some(std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused)
        )
    };
    loop {
        let requested = if connected_before {
            None
        } else {
            preferred_session.as_deref()
        };
        let opened = tokio::select! {
            _ = stopping.wait_for(|stop| *stop) => return,
            result = async {
                let keymap = if connected_before {
                    None
                } else {
                    Some(load_keymap(launch.preset, updates).await?)
                };
                Workspace::bootstrap(&socket, requested, keymap).await
            } => result,
        };
        let result = match opened {
            Ok((mut workspace, peer)) => {
                start_error = None;
                let setup = async {
                    workspace.set_terminal_compression(launch.remote);
                    workspace
                        .set_local_keymap_resolver(crate::config::shortcuts::resolve_local_keymap);
                    if connected_before {
                        restore_session(&mut workspace, preferred_session.as_deref()).await?;
                        launch.preset = tokio::task::spawn_blocking(
                            crate::config::preferences::Preferences::load,
                        )
                        .await?
                        .map_or(launch.preset, |prefs| prefs.keybind_preset);
                        workspace
                            .configure_keys(load_keymap(launch.preset, updates).await?)
                            .await?;
                    } else if preferred_session.is_none() {
                        restore_session(&mut workspace, launch.restore_session.as_deref()).await?;
                    }
                    connected_before = true;
                    retry = MIN_RETRY;
                    last_error = None;
                    follow_workspace(
                        &mut workspace,
                        &mut preferred_session,
                        read_only,
                        updates,
                        stopping.clone(),
                        (peer, &launch, &socket),
                        &mut client_scripts,
                    )
                    .await
                };
                let result = {
                    tokio::pin!(setup);
                    let mut shutdown = stopping.clone();
                    tokio::select! {
                        result = &mut setup => result,
                        // Give an already sent request and queued commands time to finish once.
                        _ = async { let _ = shutdown.wait_for(|stop| *stop).await; } => {
                            time::timeout(Duration::from_secs(5), setup).await.unwrap_or(Ok(()))
                        }
                    }
                };
                let _ = workspace.close().await;
                result.map_err(|error| format!("{error:#}"))
            }
            Err(error) if missing_server(&error) => {
                if launch.autostart {
                    launch.autostart = false;
                    let socket = socket.clone();
                    match tokio::task::spawn_blocking(move || {
                        rex_client::server_install::start_personal_server(&socket)
                    })
                    .await
                    {
                        Ok(Ok(())) => continue,
                        Ok(Err(error)) => start_error = Some(format!("{error:#}")),
                        Err(error) => start_error = Some(error.to_string()),
                    }
                }
                Err(start_error.clone().unwrap_or_else(|| format!("{error:#}")))
            }
            Err(error) => Err(format!("{error:#}")),
        };
        let Err(message) = result else { return };
        if *stopping.borrow() || updates.is_closed() {
            return;
        }
        if last_error.as_ref() != Some(&message) {
            if updates
                .send(WorkspaceUpdate::Disconnected(message.clone()))
                .await
                .is_err()
            {
                return;
            }
            last_error = Some(message);
        }
        tokio::select! {
            _ = stopping.wait_for(|stop| *stop) => return,
            _ = time::sleep(retry) => {}
        }
        retry = (retry * 2).min(Duration::from_secs(4));
    }
}

async fn restore_session(workspace: &mut Workspace, preferred: Option<&str>) -> Result<()> {
    let Some(id) = preferred else { return Ok(()) };
    let state = workspace.state();
    if state.view.as_ref().is_some_and(|v| v.session_id == id)
        || !state.sessions.iter().any(|s| s.session_id == id)
    {
        return Ok(());
    }
    match workspace
        .apply(WorkspaceAction::SelectSession(id.to_owned()))
        .await
    {
        // The catalog may have changed between bootstrap and attach.
        Err(error) if error.rejection().is_some() => Ok(workspace.refresh().await?),
        result => result.map_err(Into::into),
    }
}

fn same_drag_target(first: &WorkspaceAction, next: &WorkspaceAction) -> bool {
    use WorkspaceAction::{ResizeFloating, ResizeSplit};
    match (first, next) {
        (
            ResizeFloating { layer_id, .. },
            ResizeFloating {
                layer_id: other, ..
            },
        ) => layer_id == other,
        (
            ResizeSplit {
                direction,
                before,
                after,
                ..
            },
            ResizeSplit {
                direction: other_direction,
                before: other_before,
                after: other_after,
                ..
            },
        ) => direction == other_direction && before == other_before && after == other_after,
        _ => false,
    }
}

async fn next_workspace_command(
    actions: &mut mpsc::UnboundedReceiver<Command>,
    deferred: &mut Option<Command>,
    geometry_receipts: &mut Vec<u64>,
) -> Option<Command> {
    let mut command = match deferred.take() {
        Some(command) => command,
        None => actions.recv().await?,
    };
    // Only collapse pointer samples already in the queue. Keep the first different
    // command in place so input, script calls, releases and other targets stay ordered.
    while let Command::DragGeometry { action, request } = &command {
        geometry_receipts.push(*request);
        let Ok(next) = actions.try_recv() else { break };
        if !matches!(&next, Command::DragGeometry {action: next, ..} if same_drag_target(action, next))
        {
            *deferred = Some(next);
            break;
        }
        command = next;
    }
    Some(command)
}

struct Preopened {
    key: (String, String),
    task: oneshot::Receiver<ApiResult<TerminalData>>,
}

impl Preopened {
    fn start(workspace: &mut Workspace, pinned_tab: Option<&str>) -> Option<Self> {
        let view = workspace.state().view.as_ref()?;
        let id = pinned_tab.or(view.active_window_id.as_deref())?;
        let tab = view.windows.iter().find(|tab| tab.window_id == id)?;
        let key = (view.session_id.clone(), tab.focused_block_id.clone()?);
        let request = workspace.begin_open_terminal(&key.0, &key.1).ok()?;
        let (ready, task) = oneshot::channel();
        tokio::spawn(async move {
            if let Err(Ok(mut data)) = ready.send(request.await) {
                let _ = data.close().await;
            }
        });
        Some(Self { key, task })
    }

    fn take_for(pending: &mut Option<Self>, key: &(String, String)) -> Option<Self> {
        if pending.as_ref().is_some_and(|pane| &pane.key == key) {
            pending.take()
        } else {
            None
        }
    }

    fn unused_data(&mut self) -> Option<TerminalData> {
        self.task.close();
        self.task.try_recv().ok().and_then(ApiResult::ok)
    }

    async fn finish(mut self) -> ApiResult<TerminalData> {
        (&mut self.task).await?
    }
}

impl Drop for Preopened {
    fn drop(&mut self) {
        if let Some(mut data) = self.unused_data() {
            tokio::spawn(async move {
                let _ = data.close().await;
            });
        }
    }
}

struct OrderedScript {
    id: u64,
    action: String,
    deadline: time::Instant,
}

async fn next_script(
    scripts: &mut FuturesUnordered<impl Future<Output = Command>>,
    ordered: Option<&OrderedScript>,
) -> Result<Option<Command>> {
    match ordered {
        Some(script) => time::timeout_at(script.deadline, scripts.next())
            .await
            .context("timed out waiting for client.action"),
        None => Ok(scripts.next().await),
    }
}

async fn follow_workspace(
    workspace: &mut Workspace,
    preferred_session: &mut Option<String>,
    read_only: bool,
    updates: &async_channel::Sender<WorkspaceUpdate>,
    mut stopping: watch::Receiver<bool>,
    (peer, launch, socket): (
        Option<rex_api::connection::LocalPeer>,
        &WorkspaceLaunch,
        &std::path::Path,
    ),
    client_scripts: &mut client_scripts::Registration,
) -> Result<()> {
    if let Err(error) = client_scripts.restore(workspace).await {
        let _ = updates
            .send(WorkspaceUpdate::Error(format!(
                "Could not reload client scripts. {error:#}"
            )))
            .await;
    }
    // A sender belongs to one handshake. Dropping this receiver on transport loss
    // discards old mutations, including ones arriving while the UI still shows an old frame.
    let (commands, mut actions) = mpsc::unbounded_channel();
    let actor = commands.downgrade();
    let first_snapshot = Arc::new(tokio::sync::Notify::new());
    let mut last = Arc::new(workspace.state().clone());
    let remote = launch.remote;
    let initial_tab = launch.pinned_tab.as_ref().map(|pin| match pin {
        PinnedTab::Detached(id) | PinnedTab::QuickTerminal(id) => id.as_str(),
    });
    let mut prefetched = remote
        .then(|| Preopened::start(workspace, initial_tab))
        .flatten();
    let mut registering = remote && !read_only;
    let mut claiming = if registering {
        prefetched.as_ref().map(|pane| pane.key.clone())
    } else {
        None
    };
    let claim = claiming
        .as_ref()
        .map(|(session, block)| workspace.preclaim_terminal(session, block))
        .transpose()?;
    let initial_claim = async move {
        if let Some(claim) = claim {
            claim.await?;
        }
        Ok::<_, ApiError>(())
    };
    tokio::pin!(initial_claim);
    let registered = if registering {
        workspace.begin_focus_history()?
    } else {
        None
    };
    let initial_focus = async move {
        if let Some(registered) = registered {
            registered.await?;
        }
        Ok::<_, ApiError>(())
    };
    tokio::pin!(initial_focus);
    let has_view = last.view.is_some();
    let startup_timeout = time::sleep(match (remote, has_view) {
        (true, true) => Duration::from_millis(500),
        (false, true) => Duration::from_millis(100),
        (_, false) => Duration::ZERO,
    });
    let startup = async {
        tokio::select! {
            _ = first_snapshot.notified() => (),
            _ = startup_timeout => (),
        }
        if remote && has_view {
            time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::pin!(startup);
    let mut setup = Some(peer);
    *preferred_session = last.view.as_ref().map(|view| view.session_id.clone());
    let (performed, mut performances) = workspace.enable_perform()?;
    let (responder, mut prompts) = if read_only {
        (None, None)
    } else {
        let (responder, events) = workspace.enable_prompts()?;
        (Some(responder), Some(events))
    };
    static CONNECTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    crate::platform::perf_trace::first("t_workspace_connected", &CONNECTED);
    if updates
        .send(WorkspaceUpdate::Connected {
            state: last.clone(),
            commands: WorkspaceCommands(
                commands,
                responder,
                performed.clone(),
                workspace.clipboard_events(),
                Arc::new(AtomicU64::new(1)),
                first_snapshot.clone(),
                client_scripts.status.subscribe(),
            ),
        })
        .await
        .is_err()
    {
        return Ok(());
    }
    let (yield_script, mut yielded) = mpsc::unbounded_channel::<String>();
    let process = async {
        let mut custom = custom_actions::Running::default();
        let mut scripts = FuturesUnordered::new();
        let mut input_replies = FuturesUnordered::new();
        let mut focus_replies = FuturesOrdered::new();
        let mut ordered_script = None;
        let mut draining = false;
        let mut deferred = None;
        let mut geometry_receipts = Vec::new();
        let mut startup_geometry = VecDeque::new();
        let mut streams = HashMap::<(String, String), VecDeque<DataReply>>::new();
        let mut openings = JoinSet::new();
        loop {
            // Data sockets opened on this runtime may still be read by pane workers.
            // Finish their pending input, close handshakes and disown requests before
            // shutting down the reactor they use.
            if draining && let Some(mut pane) = prefetched.take() {
                if let Some(mut data) = pane.unused_data() {
                    let _ = data.close().await;
                }
                workspace.release_terminal(&pane.key.0, &pane.key.1).await?;
            }
            if draining
                && streams.is_empty()
                && input_replies.is_empty()
                && focus_replies.is_empty()
                && claiming.is_none()
                && startup_geometry.is_empty()
            {
                actions.close();
            }
            let mut initialize = false;
            let command = tokio::select! {
                _ = &mut startup, if !draining && setup.is_some() && ordered_script.is_none() && focus_replies.is_empty() && openings.is_empty() => {
                    initialize = true;
                    None
                }
                _ = stopping.wait_for(|stop| *stop), if !draining => {
                    draining = true;
                    continue;
                }
                script = next_script(&mut scripts, ordered_script.as_ref()), if !scripts.is_empty() => script?,
                Some(opened) = openings.join_next(), if !openings.is_empty() => Some(opened?),
                Some(capture) = custom.captures.join_next(), if !custom.captures.is_empty() => {
                    capture?;
                    continue;
                }
                completed = focus_replies.next(), if !focus_replies.is_empty() => completed,
                Some(result) = input_replies.next(), if !input_replies.is_empty() => {
                    result?;
                    continue;
                }
                result = &mut initial_claim, if claiming.is_some() => {
                    Some(Command::StartupClaim(result))
                }
                result = &mut initial_focus, if registering => {
                    registering = false;
                    if let Err(error) = result && error.rejection().is_none() {
                        return Err(error.into());
                    }
                    continue;
                }
                Some(name) = yielded.recv() => {
                    if ordered_script.as_ref().is_some_and(|script| name.is_empty() || script.action == name) {
                        ordered_script = None;
                    }
                    continue;
                }
                command = async {
                    if claiming.is_none() && let Some(command) = startup_geometry.pop_front() {
                        return Some(command);
                    }
                    next_workspace_command(&mut actions, &mut deferred, &mut geometry_receipts).await
                }, if (ordered_script.is_none() || draining) && input_replies.len() + focus_replies.len() < MAX_PENDING_INPUTS => {
                    let Some(command) = command else { return Ok(()) };
                    Some(command)
                }
                change = workspace.wait_for_change(), if !draining && ordered_script.is_none() && focus_replies.is_empty() && (!remote || setup.is_none()) => {
                    change?;
                    None
                }
            };
            let mut config_reply = None;
            let mut settled_focus = None;
            let mut settled_navigation = None;
            let mut tab_update = None;
            let changed = if let Some(command) = command {
                let changed = match command {
                    Command::CustomAction(run, reply) => {
                        let outcome = if !draining && !read_only {
                            custom.start(workspace, *run).await
                        } else {
                            Err(anyhow::anyhow!(
                                "This connection cannot start a custom action"
                            ))
                        };
                        let _ = reply.send(outcome);
                        workspace.refresh().await?;
                        true
                    }
                    Command::CustomActionCaptured(captured) => {
                        let custom_actions::Captured { completion, text } = *captured;
                        if draining {
                            completion.discard(workspace);
                            false
                        } else {
                            let result = completion.finish(workspace, Some(text)).await;
                            report_custom_completion(result, updates).await;
                            workspace.refresh().await?;
                            true
                        }
                    }
                    Command::TearOutPane {
                        session,
                        window,
                        block,
                    } => {
                        if read_only || draining {
                            continue;
                        }
                        match workspace.tear_out_pane(&session, &window, &block).await {
                            Ok(id) => tab_update = Some(WorkspaceUpdate::PaneTornOut(id)),
                            Err(error) => {
                                report_action(Err(error), None, &performed, updates).await?
                            }
                        }
                        true
                    }
                    Command::DragGeometry { action, .. } => {
                        let rejected = if read_only {
                            let _ = updates
                                .send(WorkspaceUpdate::Error("This window is read-only".into()))
                                .await;
                            true
                        } else {
                            // Both wire methods address a specific layer or pair of blocks in
                            // this session. Detached windows can resize a non-focused tab.
                            let outcome = workspace.apply(action).await;
                            let rejected = outcome.is_err();
                            report_action(outcome, None, &performed, updates).await?;
                            rejected
                        };
                        if rejected {
                            workspace.refresh_active_view().await?;
                        }
                        true
                    }
                    Command::SelectFocus {
                        session,
                        target,
                        request,
                    } => {
                        if read_only {
                            settled_focus = Some(request);
                            true
                        } else {
                            let sent = workspace.begin_focus(&session, &target);
                            focus_replies.push_back(async move {
                                let outcome = match sent {
                                    Ok(receipt) => receipt.await,
                                    Err(error) => Err(error),
                                };
                                Command::FocusReceipt { request, outcome }
                            });
                            false
                        }
                    }
                    Command::FocusReceipt { request, outcome } => {
                        report_action(outcome, None, &performed, updates).await?;
                        if !focus_replies.is_empty() || draining {
                            continue;
                        }
                        workspace.refresh_active_view().await?;
                        settled_focus = Some(request);
                        true
                    }
                    Command::Disown(session, block) => {
                        let outcome = workspace.release_terminal(&session, &block).await;
                        report_action(outcome, None, &performed, updates).await?;
                        false
                    }
                    Command::SetClientScripts(files, reply) => {
                        if read_only || draining {
                            let _ = reply.send(Err(anyhow::anyhow!(
                                "The connection is read-only or closing"
                            )));
                            continue;
                        }
                        let result = client_scripts.replace(workspace, files).await;
                        let changed = result.is_ok();
                        let _ = reply.send(result);
                        changed
                    }
                    Command::SetClientLabel(label) => {
                        let result = workspace.set_client_label(&label).await;
                        report_action(result, None, &performed, updates).await?;
                        false
                    }
                    Command::SetUndoCloseSeconds(seconds) => {
                        workspace.set_undo_close_seconds(seconds);
                        false
                    }
                    Command::Action(action, request, hosts, navigation) => {
                        // A layout edit or Lua action can derive its target from server
                        // focus. The view request follows previously written focus events.
                        if !focus_replies.is_empty() {
                            workspace.refresh_active_view().await?;
                        }
                        if let Some(request) = &request
                            && let Some(sid) = request.session_id.as_deref()
                            && workspace
                                .state()
                                .view
                                .as_ref()
                                .is_none_or(|view| view.session_id != sid)
                        {
                            performed.performed(
                                request.call_id.clone(),
                                Err(("refused", "The requested session is no longer active")),
                            )?;
                            if let Some(token) = navigation {
                                let _ = updates
                                    .send(WorkspaceUpdate::NavigationSettled {
                                        token,
                                        restored: false,
                                    })
                                    .await;
                            }
                            continue;
                        }
                        let call_id = request.map(|r| r.call_id);
                        if read_only
                            && !matches!(
                                action,
                                WorkspaceAction::SelectSession(_)
                                    | WorkspaceAction::Refresh
                                    | WorkspaceAction::Layout(
                                        rex_api::workspace::LayoutAction::ApplyKeymapDefaults(_)
                                    )
                            )
                        {
                            if let Some(id) = call_id {
                                performed
                                    .performed(id, Err(("refused", "This window is read-only")))?;
                            }
                            let _ = updates
                                .send(WorkspaceUpdate::Error("This window is read-only".into()))
                                .await;
                            if let Some(token) = navigation {
                                let _ = updates
                                    .send(WorkspaceUpdate::NavigationSettled {
                                        token,
                                        restored: false,
                                    })
                                    .await;
                            }
                            continue;
                        }
                        if let WorkspaceAction::PerformServer {
                            action,
                            args,
                            origin,
                            block_id,
                        } = action
                        {
                            let (id, reply) = workspace.begin_routed_action(
                                &action,
                                &args,
                                &origin,
                                block_id.as_deref(),
                                hosts,
                            )?;
                            // Preserve normal ordering until this action ends or Rex shows its
                            // prompt. A yielded action can finish after later command replies.
                            ordered_script = Some(OrderedScript {
                                id,
                                action,
                                deadline: time::Instant::now() + Duration::from_secs(35),
                            });
                            scripts.push(async move {
                                let result = reply
                                    .await
                                    .map_err(ApiError::from)
                                    .and_then(|result| result);
                                Command::ScriptFinished {
                                    id,
                                    call_id,
                                    result,
                                }
                            });
                            continue;
                        }
                        let reload = matches!(action, WorkspaceAction::ReloadConfig);
                        let outcome = if matches!(launch.pinned_tab, Some(PinnedTab::Detached(_))) {
                            workspace
                                .apply_with_local_tabs(action)
                                .await
                                .map(|created| {
                                    tab_update = created.map(WorkspaceUpdate::LocalTabCreated);
                                })
                        } else {
                            workspace.apply(action).await
                        };
                        settled_navigation = navigation.map(|token| (token, outcome.is_ok()));
                        if let (true, Some(id)) = (reload, call_id.as_ref()) {
                            let outcome = match outcome {
                                Ok(()) => Ok(()),
                                Err(error) if error.rejection().is_some() => Err(error.to_string()),
                                Err(error) => return Err(error.into()),
                            };
                            config_reply = Some((id.clone(), outcome));
                        } else {
                            report_action(outcome, call_id, &performed, updates).await?;
                        }
                        true
                    }
                    Command::ScriptFinished {
                        id,
                        call_id,
                        result,
                    } => {
                        if ordered_script
                            .as_ref()
                            .is_some_and(|script| script.id == id)
                        {
                            ordered_script = None;
                        }
                        let outcome = match result {
                            Ok(reply) => workspace.finish_server_action(reply).await,
                            Err(error) => Err(error),
                        };
                        report_action(outcome, call_id, &performed, updates).await?;
                        true
                    }
                    Command::Open(session, block, reply) => {
                        if reply.is_closed() {
                            continue;
                        }
                        let key = (session, block);
                        // Rex allows a single live data socket per viewer and block. A rapid
                        // tab switch can request a new pane before the previous one releases it.
                        if let Some(waiting) = streams.get_mut(&key) {
                            waiting.retain(|request| !request.is_closed());
                            waiting.push_back(reply);
                        } else {
                            let mut waiting = VecDeque::from([reply]);
                            let pending = Preopened::take_for(&mut prefetched, &key);
                            if open_next(workspace, &mut openings, &key, &mut waiting, pending)? {
                                streams.insert(key, waiting);
                            }
                        }
                        false
                    }
                    Command::Opened {
                        key,
                        reply,
                        result,
                        prefetched,
                    } => {
                        let opened = result.is_ok();
                        if prefetched && !opened {
                            workspace.release_terminal(&key.0, &key.1).await?;
                        }
                        let delivery = result.map(|data| Delivery {
                            data: Some(*data),
                            release: Some(key.clone()),
                            actor: actor.clone(),
                        });
                        acknowledge(reply, delivery)?;
                        if !opened
                            && let Some(mut waiting) = streams.remove(&key)
                            && open_next(workspace, &mut openings, &key, &mut waiting, None)?
                        {
                            streams.insert(key, waiting);
                        }
                        false
                    }
                    Command::Replace(session, block, reply) => {
                        if !reply.is_closed() {
                            let target = (session, block);
                            if streams.contains_key(&target) {
                                let replacement = workspace
                                    .open_terminal(&target.0, &target.1)
                                    .await
                                    .map(|data| Delivery {
                                        data: Some(data),
                                        release: None,
                                        actor: actor.clone(),
                                    });
                                acknowledge(reply, replacement)?;
                            } else {
                                let _ = reply.send(Err(ApiError::Protocol(
                                    "pane no longer owns its data stream".into(),
                                )));
                            }
                        }
                        false
                    }
                    Command::BlockShortcuts {
                        session,
                        block,
                        reply,
                    } => {
                        if !reply.is_closed() {
                            let _ = reply.send(workspace.begin_block_shortcuts(&session, &block));
                        }
                        false
                    }
                    Command::BlockMenu {
                        session,
                        block,
                        col,
                        row,
                        reply,
                    } => {
                        if !reply.is_closed() {
                            let _ =
                                reply.send(workspace.begin_block_menu(&session, &block, col, row));
                        }
                        false
                    }
                    Command::ServerDiagnostics(reply) => {
                        if !reply.is_closed() {
                            let _ = reply.send(workspace.begin_server_diagnostics());
                        }
                        false
                    }
                    Command::CompleteTarget(prefix, reply) => {
                        if !reply.is_closed() {
                            let _ = reply.send(workspace.begin_target_completion(&prefix));
                        }
                        false
                    }
                    Command::ResolveTarget(query, reply) => {
                        if !reply.is_closed() {
                            let _ = reply.send(workspace.begin_target_resolution(&query));
                        }
                        false
                    }
                    Command::CheckControl(reply) => {
                        if !reply.is_closed() {
                            match workspace.begin_control_check() {
                                Ok(receipt) => input_replies.push(Either::Right(async move {
                                    acknowledge(reply, receipt.await)
                                })),
                                Err(error) => acknowledge(reply, Err(error))?,
                            }
                        }
                        false
                    }
                    Command::CloseData(mut data) => {
                        let _ = data.close().await;
                        false
                    }
                    Command::StartupClaim(result) => {
                        if let Some((session, block)) = claiming.take() {
                            match result {
                                Ok(()) => workspace.accept_preclaim(&session, &block),
                                Err(error) => {
                                    let Some(rejected) = error.rejection() else {
                                        return Err(error.into());
                                    };
                                    for command in startup_geometry.drain(..) {
                                        if let Command::Input(_, _, _, reply) = command {
                                            let _ = reply.send(Err(rejected.clone().into()));
                                        }
                                    }
                                }
                            }
                            let key = (session.clone(), block.clone());
                            if !streams.contains_key(&key)
                                && prefetched.as_ref().is_none_or(|pane| pane.key != key)
                            {
                                workspace.release_terminal(&session, &block).await?;
                            }
                        }
                        false
                    }
                    Command::Input(session, block, input, reply) => {
                        if claiming
                            .as_ref()
                            .is_some_and(|(s, b)| s == &session && b == &block)
                            && matches!(&input, Input::Resize { .. } | Input::Theme(_))
                        {
                            if startup_geometry.len() < MAX_PENDING_INPUTS {
                                startup_geometry
                                    .push_back(Command::Input(session, block, input, reply));
                            } else {
                                let _ = reply.send(Err(ApiError::Protocol(
                                    "Too many pending terminal layout requests".into(),
                                )));
                            }
                        } else if read_only {
                            let _ = reply
                                .send(Err(ApiError::Protocol("This window is read-only".into())));
                        } else {
                            match workspace
                                .begin_terminal_input(&session, &block, input)
                                .await
                            {
                                Ok(receipt) => input_replies.push(Either::Left(async move {
                                    acknowledge(reply, receipt.await)
                                })),
                                Err(error) => acknowledge(reply, Err(error))?,
                            }
                        }
                        false
                    }
                    Command::Release {
                        target: key,
                        abandoned,
                        reply,
                    } => {
                        if let Some(mut data) = abandoned {
                            let _ = data.close().await;
                        }
                        if let Some(mut waiting) = streams.remove(&key) {
                            let released = workspace.release_terminal(&key.0, &key.1).await;
                            if let Some(reply) = reply {
                                acknowledge(reply, released)?;
                            } else {
                                released?;
                            }
                            if open_next(workspace, &mut openings, &key, &mut waiting, None)? {
                                streams.insert(key, waiting);
                            }
                        } else if let Some(reply) = reply {
                            let _ = reply.send(Ok(()));
                        }
                        false
                    }
                };
                if workspace.take_split_ratio_notice() {
                    let _ = updates.send(WorkspaceUpdate::SplitRatioOverridden).await;
                }
                let queued = workspace.take_client_actions();
                if !draining && !queued.is_empty() {
                    let _ = updates.send(WorkspaceUpdate::ClientActions(queued)).await;
                }
                changed
            } else {
                if initialize && let Some(peer) = setup.take() {
                    workspace.complete_bootstrap(peer).await?;
                    crate::platform::perf_trace::mark("t_workspace_metadata_ready");
                    if !read_only {
                        if workspace.state().server.same_account_server_peer {
                            tokio::task::spawn_blocking(
                                crate::platform::shell_integration::prepare,
                            )
                            .await?;
                        }
                        if !remote {
                            workspace.enable_focus_history().await?;
                        }
                    }
                } else {
                    workspace.refresh().await?;
                }
                true
            };
            // Input can produce thousands of acknowledgements per minute. A layout
            // invalidation received with one is picked up by wait_for_change above.
            if !changed {
                continue;
            }
            let terminal_exits = workspace.take_terminal_exits();
            let mut finished_action = false;
            for exit in terminal_exits {
                if let Some(completion) = custom.finished(exit) {
                    if draining {
                        completion.discard(workspace);
                        continue;
                    }
                    if completion.needs_file(workspace.state()) {
                        custom.capture(socket.to_owned(), completion, actor.clone());
                        continue;
                    }
                    finished_action = true;
                    let result = completion.finish(workspace, None).await;
                    report_custom_completion(result, updates).await;
                }
            }
            if finished_action {
                workspace.refresh().await?;
            }
            custom.reconcile(workspace);
            let state = workspace.state();
            let state_changed = state != last.as_ref();
            if state_changed {
                *preferred_session = state.view.as_ref().map(|view| view.session_id.clone());
                last = Arc::new(state.clone());
            }
            // Even a refused drag needs the authoritative geometry before its receipt.
            if !draining && (state_changed || !geometry_receipts.is_empty()) {
                let _ = updates.send(WorkspaceUpdate::Snapshot(last.clone())).await;
            }
            // The tab must be present in the UI's snapshot before it can be pinned.
            if let Some(update) = tab_update {
                let _ = updates.send(update).await;
            }
            let notifications = workspace.take_notifications();
            if !draining && !notifications.is_empty() {
                let _ = updates
                    .send(WorkspaceUpdate::Notifications(notifications))
                    .await;
            }
            let block_events = workspace.take_block_events();
            if !draining && !block_events.is_empty() {
                let _ = updates
                    .send(WorkspaceUpdate::BlockEvents(block_events))
                    .await;
            }
            for request in geometry_receipts.drain(..) {
                if !draining {
                    let _ = updates
                        .send(WorkspaceUpdate::GeometrySettled { request })
                        .await;
                }
            }
            if let Some(request) = settled_focus
                && !draining
            {
                let _ = updates
                    .send(WorkspaceUpdate::FocusSettled { request })
                    .await;
            }
            if let Some((token, restored)) = settled_navigation
                && !draining
            {
                let _ = updates
                    .send(WorkspaceUpdate::NavigationSettled { token, restored })
                    .await;
            }
            // The GPUI receiver processes the snapshot before this reply. A caller
            // can use a newly configured shortcut as soon as `rex do` returns.
            if let Some((call_id, outcome)) = config_reply {
                if draining {
                    performed.performed(call_id, Err(("refused", "The window is closing")))?;
                } else if updates
                    .send(WorkspaceUpdate::ConfigReloadFinished { call_id, outcome })
                    .await
                    .is_err()
                {
                    return Ok(());
                }
            }
        }
    };
    let forward = async {
        if let Some(events) = prompts.as_mut() {
            while let Some(event) = events.recv().await {
                if let PromptEvent::Requested(prompt) = &event {
                    let _ = yield_script.send(prompt.action.clone());
                }
                if updates.send(WorkspaceUpdate::Prompt(event)).await.is_err() {
                    break;
                }
            }
        }
        // The ordered loop owns recovery and delivers the reason if the socket closes.
        std::future::pending::<()>().await
    };
    let forward_perform = async {
        while let Some(request) = performances.recv().await {
            if updates
                .send(WorkspaceUpdate::Perform(request))
                .await
                .is_err()
            {
                break;
            }
        }
        std::future::pending::<()>().await
    };
    tokio::select! { result = process => result, _ = forward => unreachable!(), _ = forward_perform => unreachable!() }
}

async fn report_custom_completion(
    result: Result<Option<String>>,
    updates: &async_channel::Sender<WorkspaceUpdate>,
) {
    let update = match result {
        Ok(Some(target)) => WorkspaceUpdate::CustomActionDelivered(target),
        Ok(None) => return,
        Err(error) => WorkspaceUpdate::Error(format!("{error:#}")),
    };
    let _ = updates.send(update).await;
}

async fn report_action(
    result: ApiResult<()>,
    call_id: Option<String>,
    performed: &PromptResponder,
    updates: &async_channel::Sender<WorkspaceUpdate>,
) -> Result<()> {
    match result {
        Ok(()) => {
            if let Some(id) = call_id {
                performed.performed(id, Ok(serde_json::Value::Null))?;
            }
        }
        Err(error) if error.rejection().is_some() => {
            if let Some(id) = call_id {
                performed.performed(id, Err(("refused", &error.to_string())))?;
            }
            let _ = updates
                .send(WorkspaceUpdate::Error(error.to_string()))
                .await;
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn open_next(
    workspace: &mut Workspace,
    openings: &mut JoinSet<Command>,
    key: &(String, String),
    waiting: &mut VecDeque<DataReply>,
    mut preopened: Option<Preopened>,
) -> Result<bool> {
    while let Some(reply) = waiting.pop_front() {
        let prefetched = preopened.is_some();
        if reply.is_closed() && !prefetched {
            continue;
        }
        let request = if let Some(pane) = preopened.take() {
            Either::Left(pane.finish())
        } else {
            match workspace.begin_open_terminal(&key.0, &key.1) {
                Ok(request) => Either::Right(request),
                Err(error) => {
                    acknowledge(reply, Err(error))?;
                    continue;
                }
            }
        };
        let key = key.clone();
        openings.spawn(async move {
            Command::Opened {
                key,
                reply,
                result: request.await.map(Box::new),
                prefetched,
            }
        });
        return Ok(true);
    }
    Ok(false)
}

fn acknowledge<T>(reply: oneshot::Sender<ApiResult<T>>, result: ApiResult<T>) -> Result<()> {
    let fatal = result
        .as_ref()
        .err()
        .filter(|error| {
            error.rejection().is_none()
                && !matches!(error.without_context(), ApiError::TerminalData(_))
        })
        .map(|error| anyhow::anyhow!("{error:#}"));
    // The pane receives the original typed error. An uncertain control response
    // also invalidates this workspace and every sender belonging to it.
    let _ = reply.send(result);
    fatal.map_or(Ok(()), Err)
}

#[cfg(test)]
#[path = "../../../../tests/common/mod.rs"]
pub(crate) mod test_server;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink, process::Command};
    use test_server::Server;

    #[tokio::test]
    async fn connected_client_label_can_be_changed_and_cleared() -> Result<()> {
        use serde_json::{Value, json};
        let server = Server::start()?;
        let mut workspace = Workspace::open(&server.socket, None).await?;
        let id = workspace
            .state()
            .client_id
            .clone()
            .context("missing client id")?;
        let inspect = || -> Result<Value> {
            Ok(serde_json::from_str(&server.rex(&[
                "api",
                "call",
                "client.inspect",
                &json!({"client_id": id}).to_string(),
            ])?)?)
        };
        workspace.set_client_label("studio").await?;
        assert_eq!(inspect()?["client"]["info"]["label"], "studio");
        workspace.set_client_label("").await?;
        assert!(
            inspect()?["client"]["info"]["label"]
                .as_str()
                .unwrap_or_default()
                .is_empty()
        );

        Ok(())
    }

    #[tokio::test]
    async fn drag_updates_keep_input_and_other_targets_in_order() {
        use super::Command::{Action, DragGeometry, Input as SendInput};
        #[derive(Debug, PartialEq)]
        enum Seen {
            Geometry(Vec<u64>),
            Paste,
            ApiResize,
        }
        use Seen::*;
        let layer = |id: &str, request| DragGeometry {
            action: WorkspaceAction::ResizeFloating {
                layer_id: id.into(),
                bounds: [request as f32 / 100., 0., 0.5, 0.5],
            },
            request,
        };
        let split = |after: &str, request| DragGeometry {
            action: WorkspaceAction::ResizeSplit {
                direction: rex_api::workspace::Direction::Right,
                before: "one".into(),
                after: after.into(),
                ratio: request as f32 / 100.,
            },
            request,
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (reply, _receipt) = oneshot::channel();
        let api_action = WorkspaceAction::ResizeFloating {
            layer_id: "a".into(),
            bounds: [0.25; 4],
        };
        for cmd in [
            layer("a", 1),
            layer("a", 2),
            SendInput(
                "session".into(),
                "one".into(),
                Input::Paste("typed".into()),
                reply,
            ),
            layer("a", 3),
            Action(api_action.clone(), None, Vec::new(), None),
            layer("a", 4),
            layer("b", 5),
            split("two", 6),
            split("two", 7),
            split("three", 8),
        ] {
            tx.send(cmd).unwrap();
        }
        drop(tx);
        let mut deferred = None;
        let mut receipts = Vec::new();
        let mut order = Vec::new();
        while let Some(command) =
            next_workspace_command(&mut rx, &mut deferred, &mut receipts).await
        {
            match command {
                DragGeometry { request, .. } => {
                    assert_eq!(receipts.last(), Some(&request));
                    order.push(Geometry(std::mem::take(&mut receipts)));
                }
                SendInput(_, _, Input::Paste(text), _) if text == "typed" => order.push(Paste),
                Action(action, None, _, None) if action == api_action => order.push(ApiResize),
                _ => panic!("unexpected command"),
            }
        }
        assert_eq!(
            order,
            [
                Geometry(vec![1, 2]),
                Paste,
                Geometry(vec![3]),
                ApiResize,
                Geometry(vec![4]),
                Geometry(vec![5]),
                Geometry(vec![6, 7]),
                Geometry(vec![8]),
            ]
        );
    }

    async fn next_update<T>(
        receiver: &async_channel::Receiver<WorkspaceUpdate>,
        select: impl Fn(WorkspaceUpdate) -> Option<T>,
    ) -> Result<T> {
        time::timeout(Duration::from_secs(8), async {
            loop {
                if let Some(result) = select(receiver.recv().await?) {
                    return Ok(result);
                }
            }
        })
        .await
        .context("no matching workspace update")?
    }

    fn connected(update: WorkspaceUpdate) -> Option<(Arc<WorkspaceState>, WorkspaceCommands)> {
        match update {
            WorkspaceUpdate::Connected { state, commands } => Some((state, commands)),
            _ => None,
        }
    }

    fn created(update: WorkspaceUpdate) -> Option<String> {
        match update {
            WorkspaceUpdate::Snapshot(state) if state.sessions.len() == 1 => {
                state.view.as_ref().map(|view| view.session_id.clone())
            }
            _ => None,
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn drag_settlement_follows_server_geometry_even_when_unchanged_or_rejected() -> Result<()>
    {
        if Command::new("rex")
            .arg("version")
            .output()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(());
        }
        let server = Server::start()?;
        server.rex(&["new", "--shell=none", "drag", "--", "/bin/cat"])?;
        let (_worker, updates) = WorkspaceWorker::start(
            server.socket.clone(),
            None,
            false,
            WorkspaceLaunch::default(),
        )?;
        let (state, commands) = next_update(&updates, connected).await?;
        let tab = &state.view.as_ref().context("missing session")?.windows[0];
        commands.send(WorkspaceAction::NewFloating {
            window_id: tab.window_id.clone(),
            bounds: [0.1, 0.1, 0.4, 0.4],
        })?;
        let floating = |state: Arc<WorkspaceState>| {
            state
                .view
                .as_ref()?
                .windows
                .iter()
                .flat_map(|w| &w.layers)
                .find(|l| l.kind != "tiled")
                .cloned()
        };
        let layer = next_update(&updates, |update| match update {
            WorkspaceUpdate::Snapshot(state) => floating(state),
            _ => None,
        })
        .await?
        .layer_id;
        let bounds = [0.2, 0.3, 0.4, 0.4];
        let (_observer, observed) = WorkspaceWorker::start(
            server.socket.clone(),
            None,
            true,
            WorkspaceLaunch::default(),
        )?;
        let (_, observer) = next_update(&observed, connected).await?;
        let mut previous = None;
        for (commands, updates, target, expect_refusal) in [
            (&commands, &updates, layer.as_str(), false),
            (&commands, &updates, layer.as_str(), false),
            (&commands, &updates, "removed-layer", true),
            (&observer, &observed, layer.as_str(), true),
        ] {
            let request = commands.send_drag_geometry(WorkspaceAction::ResizeFloating {
                layer_id: target.into(),
                bounds: if expect_refusal {
                    [0.1, 0.1, 0.3, 0.3]
                } else {
                    bounds
                },
            })?;
            let mut last_bounds = None;
            let mut refused = false;
            time::timeout(Duration::from_secs(8), async {
                loop {
                    match updates.recv().await? {
                        WorkspaceUpdate::Snapshot(state) => {
                            if let Some(last) = previous.replace(state.clone())
                                && !commands.0.same_channel(&observer.0)
                                && state == last
                            {
                                assert!(Arc::ptr_eq(&state, &last));
                            }
                            last_bounds = floating(state).map(|l| l.bounds)
                        }
                        WorkspaceUpdate::Error(_) => refused = true,
                        WorkspaceUpdate::Disconnected(reason) => {
                            anyhow::bail!("workspace disconnected: {reason}")
                        }
                        WorkspaceUpdate::GeometrySettled { request: settled } => {
                            assert_eq!(settled, request);
                            assert_eq!(last_bounds, Some(bounds));
                            assert_eq!(refused, expect_refusal);
                            return Ok::<_, anyhow::Error>(());
                        }
                        _ => (),
                    }
                }
            })
            .await??;
        }
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pane_streams_share_control_and_release_the_last_size_claim() -> Result<()> {
        use rex_client::terminal::TerminalMirror;
        use serde_json::{Value, json};
        if let Err(error) = Command::new("rex").arg("version").output() {
            if error.kind() == std::io::ErrorKind::NotFound {
                return Ok(());
            }
            return Err(error.into());
        }
        let server = Server::start()?;
        server.rex(&[
            "new",
            "--shell=none",
            "shared",
            "--",
            "/bin/sh",
            "-c",
            "stty -echo; echo ready; exec /bin/cat",
        ])?;
        let (owner, updates) = WorkspaceWorker::start(
            server.socket.clone(),
            None,
            false,
            WorkspaceLaunch::default(),
        )?;
        let (state, commands) = next_update(&updates, connected).await?;
        let view = state.view.as_ref().context("server has a session")?;
        let session = view.session_id.clone();
        let block = view.windows[0]
            .focused_block_id
            .clone()
            .context("no terminal")?;
        let mut first = commands
            .open_terminal(session.clone(), block.clone())
            .await?;
        commands.send(WorkspaceAction::Split {
            block_id: block.clone(),
            direction: rex_api::workspace::Direction::Right,
        })?;
        let sibling = next_update(&updates, |u| match u {
            WorkspaceUpdate::Snapshot(state) => state
                .view
                .as_ref()?
                .windows
                .iter()
                .flat_map(|window| &window.layers)
                .flat_map(|layer| &layer.blocks)
                .find(|b| b.block_id != block)
                .map(|b| b.block_id.clone()),
            _ => None,
        })
        .await?;
        let mut split = commands
            .open_terminal(session.clone(), sibling.clone())
            .await?;
        let reopen = commands.open_terminal(session.clone(), block.clone());
        tokio::pin!(reopen);
        assert!(
            time::timeout(Duration::from_millis(40), &mut reopen)
                .await
                .is_err()
        );
        let clients: Value = serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "-s",
            &session,
            "session.list_clients",
        ])?)?;
        let gui_clients = clients["clients"]
            .as_array()
            .context("missing clients")?
            .iter()
            .filter(|c| c["info"]["name"] == "rexorz")
            .collect::<Vec<_>>();
        assert_eq!(gui_clients.len(), 1);
        let size = || -> Result<Value> {
            Ok(serde_json::from_str(&server.rex(&[
                "api",
                "call",
                "-s",
                &session,
                "com.superlogical.terminal.size",
                &json!({"block_id":block,"args":{}}).to_string(),
            ])?)?)
        };
        let resize = Input::Resize {
            cols: 93,
            rows: 24,
            cell_width_px: 9,
            cell_height_px: 18,
        };
        commands
            .terminal_input(&session, &block, resize.clone())
            .await?;
        assert_eq!(size()?["owner"], gui_clients[0]["client_id"]);
        let rejected = commands
            .terminal_input(
                &session,
                &block,
                Input::Resize {
                    cols: 0,
                    rows: 24,
                    cell_width_px: 9,
                    cell_height_px: 18,
                },
            )
            .await
            .unwrap_err();
        assert!(rejected.rejection().is_some());

        let (_observer, observing) = WorkspaceWorker::start(
            server.socket.clone(),
            Some(session.clone()),
            true,
            WorkspaceLaunch::default(),
        )?;
        let (_, observer) = next_update(&observing, connected).await?;
        let mut preview = observer
            .open_terminal(session.clone(), block.clone())
            .await?;
        assert!(
            observer
                .terminal_input(&session, &block, resize.clone())
                .await
                .is_err()
        );
        preview.close().await?;
        observer.release_terminal(&session, &block).await?;

        first.close().await?;
        commands.release_terminal(&session, &block).await?;
        let mut second = time::timeout(Duration::from_secs(6), reopen).await??;
        assert!(size()?["owner"].is_null());
        commands.terminal_input(&session, &block, resize).await?;
        assert_eq!(size()?["owner"], gui_clients[0]["client_id"]);
        commands
            .terminal_input(&session, &block, Input::Paste("shared-control\n".into()))
            .await?;
        let mut mirror = TerminalMirror::new(second.channel_nonce());
        time::timeout(Duration::from_secs(5), async {
            while !mirror.is_ready() || !mirror.viewport()?.contains("shared-control") {
                mirror.push(
                    &second
                        .next_chunk()
                        .await?
                        .context("terminal stream closed")?,
                )?;
            }
            anyhow::Ok(())
        })
        .await??;
        second.close().await?;
        commands.release_terminal(&session, &block).await?;
        assert!(size()?["owner"].is_null());
        // An open response can arrive between a tab being redrawn and its future
        // getting polled. Dropping it must close the data socket and unlock the next view.
        let (handoff, abandoned) = oneshot::channel();
        commands.enqueue(super::Command::Open(
            session.clone(),
            block.clone(),
            handoff,
        ))?;
        commands
            .terminal_input(&session, &block, Input::Focus(true))
            .await?;
        drop(abandoned);
        let mut restored = time::timeout(
            Duration::from_secs(6),
            commands.open_terminal(session.clone(), block.clone()),
        )
        .await??;
        restored.close().await?;
        commands.release_terminal(&session, &block).await?;
        // A window can release its workspace before the last pane has flushed
        // its queued input or sent the Close frame on the workspace's reactor.
        drop(owner);
        time::sleep(Duration::from_millis(20)).await;
        commands
            .terminal_input(&session, &sibling, Input::Focus(false))
            .await?;
        split.close().await?;
        commands.release_terminal(&session, &sibling).await?;
        time::timeout(Duration::from_secs(2), commands.closed()).await?;
        Ok(())
    }

    #[tokio::test]
    async fn unanswered_action_times_out_only_while_blocking_the_queue() -> Result<()> {
        let ordered = OrderedScript {
            id: 1,
            action: "asking".into(),
            deadline: time::Instant::now(),
        };
        let (respond, reply) = oneshot::channel();
        let mut scripts = FuturesUnordered::new();
        scripts.push(async move {
            super::Command::ScriptFinished {
                id: 1,
                call_id: None,
                result: reply.await.map_err(ApiError::from),
            }
        });
        let expired = time::timeout(
            Duration::from_secs(1),
            next_script(&mut scripts, Some(&ordered)),
        )
        .await?;
        assert!(matches!(expired, Err(error) if error.is::<time::error::Elapsed>()));

        let yielded = next_script(&mut scripts, None);
        tokio::pin!(yielded);
        assert!(time::timeout(Duration::ZERO, &mut yielded).await.is_err());
        respond.send(serde_json::Value::Null).unwrap();
        assert!(matches!(
            yielded.await?,
            Some(super::Command::ScriptFinished {
                id: 1,
                result: Ok(_),
                ..
            })
        ));
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn lua_prompt_yields_ordered_requests_on_the_same_window() -> Result<()> {
        use rex_client::terminal::TerminalMirror;
        use serde_json::Value;
        if Command::new("rex")
            .arg("version")
            .output()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            return Ok(());
        }
        let server = Server::start()?;
        let config = server.socket.parent().unwrap().join("empty.lua");
        fs::write(
            config,
            r#"
rex.action{ name="asking", title="Ask", run=function()
  local answer = rex.ui.input{title="Wait here"}
  assert(answer == "done", "wrong answer")
  rex.client.queue("pane.zoom",{})
end }
rex.action{ name="independent", title="Independent", run=function()
  rex.client.queue("client.tab.new",{})
end }
"#,
        )?;
        server.rex(&["config", "reload"])?;
        server.rex(&["new", "--shell=none", "shared", "--", "/bin/cat"])?;
        let (_owner, updates) = WorkspaceWorker::start(
            server.socket.clone(),
            None,
            false,
            WorkspaceLaunch::default(),
        )?;
        let (state, commands) = next_update(&updates, connected).await?;
        let view = state.view.as_ref().context("missing session")?;
        let session = view.session_id.clone();
        let block = view.windows[0]
            .focused_block_id
            .clone()
            .context("missing terminal pane")?;
        let mut data = commands
            .open_terminal(session.clone(), block.clone())
            .await?;
        let script = |name: &str| WorkspaceAction::PerformServer {
            action: name.into(),
            args: Value::Null,
            origin: "palette".into(),
            block_id: None,
        };
        commands.send(script("asking"))?;
        commands.send(WorkspaceAction::NewWindow)?;
        let prompt = next_update(&updates, |event| match event {
            WorkspaceUpdate::Prompt(PromptEvent::Requested(prompt)) => Some(prompt),
            _ => None,
        })
        .await?;
        next_update(&updates, |event| match event {
            WorkspaceUpdate::Snapshot(state)
                if state.view.as_ref().is_some_and(|v| v.windows.len() == 2) =>
            {
                Some(())
            }
            _ => None,
        })
        .await?;
        commands
            .terminal_input(
                &session,
                &block,
                Input::Paste("input-during-lua-prompt\n".into()),
            )
            .await?;
        let mut mirror = TerminalMirror::new(data.channel_nonce());
        time::timeout(Duration::from_secs(3), async {
            while !mirror.is_ready() || !mirror.viewport()?.contains("input-during-lua-prompt") {
                mirror.push(&data.next_chunk().await?.context("lost data socket")?)?;
            }
            anyhow::Ok(())
        })
        .await??;
        let queued = |event| match event {
            WorkspaceUpdate::ClientActions(actions) => Some(
                actions
                    .into_iter()
                    .map(|(action, _)| action)
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        };
        commands.send(script("independent"))?;
        assert_eq!(next_update(&updates, queued).await?, ["client.tab.new"]);
        commands.reply_prompt(prompt.call_id, PromptAnswer::Text("done".into()))?;
        assert_eq!(next_update(&updates, queued).await?, ["pane.zoom"]);
        data.close().await?;
        commands.release_terminal(&session, &block).await?;
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn reconnect_uses_new_commands_and_keeps_read_only_passive() -> Result<()> {
        if let Err(error) = Command::new("rex").arg("version").output() {
            if error.kind() == std::io::ErrorKind::NotFound {
                return Ok(());
            }
            return Err(error.into());
        }
        let first = Server::start()?;
        let second = Server::start()?;
        let dir = tempfile::tempdir()?;
        let socket = dir.path().join("rex.sock");
        symlink(&first.socket, &socket)?;
        let (_owner, changes) =
            WorkspaceWorker::start(socket.clone(), None, false, WorkspaceLaunch::default())?;
        let (state, old_commands) = next_update(&changes, connected).await?;
        assert!(state.view.is_none());

        let (observer, observed) =
            WorkspaceWorker::start(socket.clone(), None, true, WorkspaceLaunch::default())?;
        let (_, observer_commands) = next_update(&observed, connected).await?;
        observer_commands.send(WorkspaceAction::NewSession)?;
        next_update(&observed, |update| match update {
            WorkspaceUpdate::Error(reason) if reason.contains("read-only") => Some(()),
            _ => None,
        })
        .await?;
        drop(observer);
        old_commands.send(WorkspaceAction::NewSession)?;
        let initial_id = next_update(&changes, created).await?;

        let replacement = dir.path().join("replacement.sock");
        symlink(&second.socket, &replacement)?;
        fs::rename(replacement, &socket)?;
        drop(first);
        next_update(&changes, |update| {
            matches!(update, WorkspaceUpdate::Disconnected(_)).then_some(())
        })
        .await?;
        let (reopened, new_commands) = next_update(&changes, connected).await?;
        assert!(reopened.sessions.is_empty());
        assert!(reopened.view.is_none());
        assert!(old_commands.send(WorkspaceAction::NewSession).is_err());
        new_commands.send(WorkspaceAction::NewSession)?;
        assert_ne!(next_update(&changes, created).await?, initial_id);
        Ok(())
    }
}

#[cfg(test)]
mod prefetch_tests {
    use super::*;

    #[tokio::test]
    async fn another_pane_does_not_consume_the_focused_prefetch() {
        let (ready, task) = oneshot::channel();
        let focused = ("session".into(), "focused".into());
        let other = ("session".into(), "other".into());
        let mut pending = Some(Preopened {
            key: focused.clone(),
            task,
        });
        assert!(Preopened::take_for(&mut pending, &other).is_none());
        assert!(!ready.is_closed());
        assert!(Preopened::take_for(&mut pending, &focused).is_some());
        assert!(ready.is_closed());
    }
}
