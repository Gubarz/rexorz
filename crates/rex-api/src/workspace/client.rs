//! Live workspace connection and socket-driven reconciliation.

use super::{
    BlockEvent, DesktopNotification, Direction, FocusTarget, ProgramResumeSummary, ServerIdentity,
    SessionView, TerminalDirectorySource, WorkspaceAction, WorkspaceState, program_resume,
    session_layout,
    sessions::{same_account_rex_server, sessions, terminal_layout},
    state::{Pending, Property},
};
use crate::Result;
use crate::error::{Context, ensure};
use crate::{
    connection::{
        Input, LocalPeer, PromptResponder, RequestRejected, TerminalData, WorkspaceControl,
        control_socket_with_revision, local_peer, ownership_args, revision, ticket_args,
    },
    history::{HistoryAction, Reversal, Walk},
    prompt::PromptEvent,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::time::{Instant, timeout, timeout_at};

pub const DEFAULT_UNDO_CLOSE_SECS: u64 = 60;
pub const MAX_UNDO_CLOSE_SECS: u64 = 600;

/// Read-only UI requests on the workspace's attached control connection.
pub enum WorkspaceQuery {
    Shortcuts {
        session: String,
        block: String,
    },
    Menu {
        session: String,
        block: String,
        col: u16,
        row: u16,
    },
    Diagnostics,
}

pub struct Workspace {
    path: PathBuf,
    terminal_compression: bool,
    pub(super) socket: WorkspaceControl,
    pub(super) state: WorkspaceState,
    next_id: u64,
    pub(super) pending: Pending,
    catalog_at: u64,
    creators_generation: u64,
    keymap_at: u64,
    pub(super) key_defaults: Option<Value>,
    server_keymap: Option<bool>,
    local_keymap: Option<fn(&Value) -> Value>,
    properties_at: HashMap<String, [Option<u64>; 5]>,
    resume_at: HashMap<String, u64>,
    resume_available: bool,
    pub(super) split_ratio_overridden: bool,
    client_actions: Vec<(String, Value)>,
    requested_ownership: HashSet<String>,
    focused_terminal: Option<String>,
    undo_close_seconds: u64,
    undo_attachments: HashMap<String, HashMap<String, Instant>>,
    history_walk: Option<Walk>,
    pub(super) track_session_selection: bool,
    bootstrap_pending: bool,
}

impl Workspace {
    pub async fn open(path: &Path, session: Option<&str>) -> Result<Self> {
        let (mut workspace, peer) = Self::bootstrap(path, session, None).await?;
        workspace.complete_bootstrap(peer).await?;
        Ok(workspace)
    }

    pub async fn bootstrap(
        path: &Path,
        session: Option<&str>,
        key_defaults: Option<Value>,
    ) -> Result<(Self, Option<LocalPeer>)> {
        let (socket, api_revision) = timeout(
            Duration::from_secs(10),
            control_socket_with_revision(path, "app", "rexorz"),
        )
        .await
        .context("timed out connecting to Rex")??;
        let peer = local_peer(&socket);
        let mut workspace = Self {
            path: path.to_owned(),
            terminal_compression: false,
            socket: WorkspaceControl::new(socket, api_revision),
            state: WorkspaceState::default(),
            next_id: 0,
            pending: Pending::default(),
            catalog_at: 0,
            creators_generation: 0,
            keymap_at: 0,
            key_defaults: None,
            server_keymap: None,
            local_keymap: None,
            properties_at: HashMap::new(),
            resume_at: HashMap::new(),
            resume_available: false,
            split_ratio_overridden: false,
            client_actions: Vec::new(),
            requested_ownership: HashSet::new(),
            focused_terminal: None,
            undo_close_seconds: DEFAULT_UNDO_CLOSE_SECS,
            undo_attachments: HashMap::new(),
            history_walk: None,
            track_session_selection: false,
            bootstrap_pending: true,
        };
        let mut args = json!({"event_scope":"all"});
        if let Some(id) = session {
            args["attach_session_ids"] = json!([id]);
        }
        let mut bootstrap = None;
        let keymap = key_defaults
            .as_ref()
            .filter(|_| workspace.server_keymap.is_none())
            .map(|_| (false, "client.keymap", json!({})));
        workspace
            .read_snapshots(
                std::iter::once((true, "session.bootstrap", args)).chain(keymap),
                |workspace, is_bootstrap, reply| {
                    if is_bootstrap {
                        bootstrap = Some(reply?);
                    } else {
                        workspace.accept_keymap_probe(reply)?;
                    }
                    Ok(())
                },
            )
            .await?;
        workspace.key_defaults = key_defaults;
        if workspace.server_keymap == Some(true)
            && let Some(defaults) = workspace.key_defaults.clone()
        {
            workspace.configure_keys(defaults).await?;
        }
        let (seq, mut boot) = bootstrap.context("missing Rex bootstrap response")?;
        workspace.state.client_id = boot["client_id"].as_str().map(str::to_owned);
        workspace.state.server = ServerIdentity {
            pid: boot["server_status"]["pid"].as_u64(),
            instance_id: boot["server_status"]["instance_id"]
                .as_str()
                .map(str::to_owned),
            host_id: boot["server_status"]["host_id"].as_str().map(str::to_owned),
            api_revision,
            started_at: boot["server_status"]["started_at"]
                .as_str()
                .map(str::to_owned),
            ..ServerIdentity::default()
        };
        workspace.state.sessions = sessions(&mut boot["attach_all"])?;
        workspace.catalog_at = seq;
        let selected = match session {
            Some(id) => boot["attached_sessions"]
                .as_array_mut()
                .and_then(|rows| {
                    rows.iter_mut()
                        .find(|row| row["session"]["session_id"] == id)
                })
                .with_context(|| format!("session {id} was not found"))?,
            None => &mut boot["selected_session"],
        };
        if !selected.is_null() {
            workspace.state.view = Some(
                serde_json::from_value(selected["view"].take())
                    .context("invalid Rex workspace view")?,
            );
        }
        if workspace.state.view.is_none()
            && let Some(session) = workspace.state.sessions.first()
        {
            workspace
                .select_session(&session.session_id.clone())
                .await?;
        }
        Ok((workspace, peer))
    }

    pub async fn complete_bootstrap(&mut self, peer: Option<LocalPeer>) -> Result<()> {
        let pid = self.state.server.pid;
        let local = tokio::task::spawn_blocking(move || same_account_rex_server(peer, pid));
        let whoami = (self.state.server.api_revision >= revision::SERVER_DIAGNOSTICS)
            .then_some("server.whoami");
        self.read_snapshots(
            ["server.version", "block_creator.list"]
                .into_iter()
                .chain(whoami)
                .map(|method| (method, method, json!({}))),
            |workspace, method, result| {
                let (_, value) = match result {
                    Ok(response) => response,
                    Err(error) if error.rejection().is_some() => return Ok(()),
                    Err(error) => return Err(error),
                };
                match method {
                    "server.version" => {
                        workspace.state.server.build = serde_json::from_value(value).ok()
                    }
                    "server.whoami" => {
                        workspace.state.server.transport =
                            value["principal"]["transport"].as_str().map(str::to_owned)
                    }
                    _ => workspace.update_creators(&value),
                }
                Ok(())
            },
        )
        .await?;
        self.state.server.same_account_server_peer = local.await?;
        self.bootstrap_pending = false;
        self.refresh().await
    }

    fn update_creators(&mut self, value: &Value) {
        self.creators_generation = value["generation"].as_u64().unwrap_or_default();
        self.state.terminal_plugins = session_layout::terminal_plugins(value);
        self.state.block_flavors = session_layout::flavor_names(value);
        self.state.supports_terminal_env = session_layout::supports_terminal_env(value);
        self.resume_available = self.state.server.supports_program_resume()
            && value["creators"].as_array().is_some_and(|creators| {
                creators.iter().any(|creator| {
                    creator["name"] == "com.superlogical.terminal"
                        && creator["api"]["methods"]["program_resume_records"].is_object()
                })
            });
    }

    pub fn enable_prompts(
        &self,
    ) -> Result<(
        PromptResponder,
        tokio::sync::mpsc::UnboundedReceiver<PromptEvent>,
    )> {
        self.socket.enable_prompts()
    }

    pub fn enable_perform(
        &self,
    ) -> Result<(
        PromptResponder,
        tokio::sync::mpsc::UnboundedReceiver<crate::prompt::PerformRequest>,
    )> {
        self.socket.enable_perform()
    }

    pub fn state(&self) -> &WorkspaceState {
        &self.state
    }

    pub fn clipboard_events(&self) -> crate::connection::TerminalClipboardEvents {
        self.socket.clipboard.clone()
    }

    fn check_terminal(&self, session: &str, block: &str) -> Result<()> {
        let exists = self
            .state
            .view
            .as_ref()
            .filter(|view| view.session_id == session)
            .is_some_and(|view| {
                view.windows
                    .iter()
                    .flat_map(|w| &w.layers)
                    .flat_map(|l| &l.blocks)
                    .any(|b| b.block_id == block && b.is_terminal())
            });
        if !exists {
            return Err(RequestRejected::local(
                "stale_target",
                "The terminal is no longer in the selected session",
            )
            .into());
        }
        Ok(())
    }

    pub fn set_terminal_compression(&mut self, enabled: bool) {
        self.terminal_compression = enabled;
    }

    /// Redeem a terminal data ticket using this workspace's attached control identity.
    pub async fn open_terminal(&mut self, session: &str, block: &str) -> Result<TerminalData> {
        self.begin_open_terminal(session, block)?.await
    }

    pub fn begin_open_terminal(
        &mut self,
        session: &str,
        block: &str,
    ) -> Result<impl Future<Output = Result<TerminalData>> + use<>> {
        self.check_terminal(session, block)?;
        let id = self.request_id()?;
        let reply = self
            .socket
            .start_snapshot(id, "data.connect", ticket_args(session, block))?;
        let path = self.path.clone();
        let compression = self.terminal_compression;
        Ok(
            async move { TerminalData::connect(&path, compression, async { Ok(reply.await?.1) }).await },
        )
    }

    pub async fn terminal_input(&mut self, session: &str, block: &str, input: Input) -> Result<()> {
        let (method, payload) = self.prepare_input(session, block, input).await?;
        self.rpc(method, payload).await?;
        Ok(())
    }

    /// Queue an event on the same ordered control socket as layout and ownership.
    /// The pane can continue reading its data stream while Rex acknowledges it.
    pub async fn begin_terminal_input(
        &mut self,
        session: &str,
        block: &str,
        input: Input,
    ) -> Result<impl Future<Output = Result<()>> + use<>> {
        let (method, payload) = self.prepare_input(session, block, input).await?;
        let id = self.request_id()?;
        self.socket.start_input(id, method, payload)
    }

    pub fn begin_query(
        &mut self,
        query: WorkspaceQuery,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<Value>>> {
        let (method, payload) = match query {
            WorkspaceQuery::Diagnostics => {
                ensure!(
                    self.state.server.supports_server_diagnostics(),
                    "Server diagnostics require a supported local connection"
                );
                ("server.diagnostics", json!({}))
            }
            WorkspaceQuery::Shortcuts { session, block } => {
                revision::require(
                    self.state.server.api_revision,
                    revision::BLOCK_ACTIONS,
                    "Live block actions",
                )?;
                (
                    "block.method",
                    json!({"session_id": session, "block_id": block, "method": "shortcuts"}),
                )
            }
            WorkspaceQuery::Menu {
                session,
                block,
                col,
                row,
            } => {
                revision::require(
                    self.state.server.api_revision,
                    revision::BLOCK_ACTIONS,
                    "Block menus",
                )?;
                (
                    "block.method",
                    json!({"session_id": session, "block_id": block, "method": "menu",
                    "args": {"at": {"x": col, "y": row}}}),
                )
            }
        };
        let id = self.request_id()?.to_string();
        self.socket.start_request(id, method, payload)
    }

    pub fn begin_target_lookup(
        &mut self,
        query: String,
        resolve: bool,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<Value>>> {
        let mut args = json!({"kinds":["session","window","block"]});
        if let Some(view) = &self.state.view {
            args["context"] = json!({"session_id":view.session_id});
        }
        let method = if resolve {
            args["queries"] = json!([query]);
            "target.resolve"
        } else {
            args["prefix"] = query.into();
            "target.complete"
        };
        let id = self.request_id()?.to_string();
        self.socket.start_request(id, method, args)
    }

    pub fn begin_control_check(&mut self) -> Result<impl Future<Output = Result<()>> + use<>> {
        let id = self.request_id()?;
        self.socket.start_input(id, "server.whoami", json!({}))
    }

    pub fn begin_focus(
        &mut self,
        session: &str,
        target: &FocusTarget,
    ) -> Result<impl Future<Output = Result<()>> + use<>> {
        let view = self.state.view.as_ref().filter(|v| v.session_id == session);
        let (valid, method, params) = match target {
            FocusTarget::Tab(id) => (
                view.is_some_and(|v| v.windows.iter().any(|tab| tab.window_id == *id)),
                "session.focus_window",
                json!({"session_id":session, "window_id":id}),
            ),
            FocusTarget::Pane(id) => (
                view.is_some_and(|v| {
                    v.windows
                        .iter()
                        .flat_map(|w| &w.layers)
                        .flat_map(|l| &l.blocks)
                        .any(|block| block.block_id == *id)
                }),
                "session.focus_block",
                json!({"session_id":session, "block_id":id}),
            ),
        };
        if !valid {
            return Err(RequestRejected::local(
                "stale_target",
                "The focus target is no longer in the selected session",
            )
            .into());
        }
        self.history_walk = None;
        let id = self.request_id()?;
        self.socket.start_input(id, method, params)
    }

    pub async fn refresh_active_view(&mut self) -> Result<()> {
        self.reconcile(false, true).await
    }

    pub fn preclaim_terminal(
        &mut self,
        session: &str,
        block: &str,
    ) -> Result<impl Future<Output = Result<()>> + use<>> {
        self.check_terminal(session, block)?;
        let receipt = if self.socket.revision() >= revision::BLOCK_OWNERSHIP {
            let id = self.request_id()?;
            Some(self.socket.start_input(
                id,
                "session.own_block",
                ownership_args(session, block),
            )?)
        } else {
            None
        };
        Ok(async move {
            if let Some(receipt) = receipt {
                receipt.await?;
            }
            Ok(())
        })
    }

    pub fn accept_preclaim(&mut self, session: &str, block: &str) {
        if self.socket.revision() >= revision::BLOCK_OWNERSHIP
            && self.check_terminal(session, block).is_ok()
        {
            self.requested_ownership.insert(block.to_owned());
        }
    }

    async fn prepare_input(
        &mut self,
        session: &str,
        block: &str,
        input: Input,
    ) -> Result<(&'static str, Value)> {
        self.check_terminal(session, block)?;
        if let Input::Focus(focused) = input {
            if focused {
                self.focused_terminal = Some(block.to_owned());
            } else if self.focused_terminal.as_deref() == Some(block) {
                self.focused_terminal = None;
            }
        }
        if matches!(
            input,
            Input::Key(_)
                | Input::DirectKey(_)
                | Input::KeySequence { .. }
                | Input::Paste(_)
                | Input::Mouse(_)
                | Input::Wheel(_)
        ) {
            self.history_walk = None;
        }
        let claim = self.socket.revision() >= revision::BLOCK_OWNERSHIP
            && input.requires_ownership()
            && !self.requested_ownership.contains(block);
        let (method, payload) = input.into_request(session, block)?;
        if claim {
            self.rpc("session.own_block", ownership_args(session, block))
                .await?;
            self.requested_ownership.insert(block.to_owned());
        }
        Ok((method, payload))
    }

    /// Release the workspace's interest in this block after the last local viewer closes.
    /// Rex automatically releases claims for closed blocks and detached sessions.
    pub async fn release_terminal(&mut self, session: &str, block: &str) -> Result<()> {
        if !self.requested_ownership.contains(block)
            || self
                .state
                .view
                .as_ref()
                .is_none_or(|v| v.session_id != session)
        {
            return Ok(());
        }
        match self
            .rpc(
                "session.disown_block",
                json!({"session_id":session,"block_ids":[block]}),
            )
            .await
        {
            Ok(_) => (),
            Err(error)
                if error
                    .rejection()
                    .map(RequestRejected::code)
                    .is_some_and(|c| {
                        matches!(c, "not_found" | "block_not_found" | "session_not_found")
                    }) => {}
            Err(error) => return Err(error),
        }
        self.requested_ownership.remove(block);
        Ok(())
    }

    pub fn take_split_ratio_notice(&mut self) -> bool {
        std::mem::take(&mut self.split_ratio_overridden)
    }

    /// Actions Rex Lua queued for this client, in reply order.
    pub fn take_client_actions(&mut self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.client_actions)
    }

    pub fn set_local_keymap_resolver(&mut self, resolve: fn(&Value) -> Value) {
        self.local_keymap = Some(resolve);
        if self.server_keymap == Some(false)
            && let Some(defaults) = &self.key_defaults
        {
            self.state.keymap = resolve(defaults);
        }
    }

    fn accept_keymap_probe(&mut self, reply: Result<(u64, Value)>) -> Result<()> {
        let supported = match reply {
            Ok(_) => true,
            Err(error)
                if error.rejection().map(RequestRejected::code) == Some("method_not_found") =>
            {
                false
            }
            Err(error) => return Err(error),
        };
        self.server_keymap = Some(supported);
        Ok(())
    }

    pub async fn set_client_scripts(&mut self, scripts: &[(String, String)]) -> Result<Value> {
        let scripts: Vec<_> = scripts
            .iter()
            .map(|(name, source)| json!({"name": name, "source": source}))
            .collect();
        let (_, report) = self
            .rpc("client.set_script", json!({"scripts": scripts}))
            .await?;
        Ok(report)
    }

    pub async fn refresh_client_keymap(&mut self) -> Result<()> {
        self.configure_keys(self.key_defaults.clone().unwrap_or_else(|| json!({})))
            .await
    }

    pub async fn set_client_label(&mut self, label: &str) -> Result<()> {
        self.rpc("client.set_label", json!({"label": label}))
            .await?;
        Ok(())
    }

    pub async fn configure_keys(&mut self, defaults: Value) -> Result<()> {
        if self.server_keymap.is_none() {
            let probe = self.rpc("client.keymap", json!({})).await;
            self.accept_keymap_probe(probe)?;
        }
        if self.server_keymap == Some(false) {
            let resolve = self
                .local_keymap
                .context("No local keymap resolver is configured")?;
            self.state.keymap = resolve(&defaults);
            self.key_defaults = Some(defaults);
            return Ok(());
        }
        let (seq, keys) = self.rpc("client.keymap", defaults.clone()).await?;
        self.key_defaults = Some(defaults);
        self.state.keymap = keys;
        self.keymap_at = seq;
        Ok(())
    }

    pub(super) fn request_id(&mut self) -> Result<u64> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .context("Rex request ID overflow")?;
        Ok(self.next_id)
    }

    pub(super) async fn rpc(
        &mut self,
        method: &'static str,
        payload: Value,
    ) -> Result<(u64, Value)> {
        let id = self.request_id()?.to_string();
        self.socket
            .request(id, method, payload, |event| self.pending.observe(event))
            .await
    }

    fn view_dirty(&self) -> bool {
        self.state.view.as_ref().is_some_and(|view| {
            self.pending
                .views
                .get(&view.session_id)
                .is_some_and(|rev| *rev > view.revision)
        })
    }

    fn other_views_dirty(&self) -> bool {
        self.state.sessions.iter().any(|s| {
            self.state.session_view(&s.session_id).is_none_or(|v| {
                self.pending
                    .views
                    .get(&s.session_id)
                    .is_some_and(|revision| *revision > v.revision)
            })
        })
    }

    async fn refresh_other_views(&mut self) -> Result<bool> {
        let active = self.state.view.as_ref().map(|v| v.session_id.as_str());
        if let Some(id) = active {
            self.state.other_views.remove(id);
        }
        let stale: Vec<_> = self
            .state
            .sessions
            .iter()
            .filter(|s| {
                Some(s.session_id.as_str()) != active
                    && self.state.other_views.get(&s.session_id).is_none_or(|v| {
                        self.pending
                            .views
                            .get(&s.session_id)
                            .is_some_and(|rev| *rev > v.revision)
                    })
            })
            .map(|s| s.session_id.clone())
            .collect();
        let read_other_views = !stale.is_empty();
        let requests = stale.into_iter().map(|id| {
            let payload = json!({"session_id":id});
            (id, "session.view", payload)
        });
        self.read_snapshots(requests, |workspace, id, reply| {
            match reply {
                Ok((_, result)) => {
                    let view: SessionView = serde_json::from_value(result)?;
                    ensure!(
                        view.session_id == id,
                        "unexpected session in workspace catalog"
                    );
                    workspace.state.other_views.insert(id, view);
                }
                Err(e) if e.rejection().map(RequestRejected::code) == Some("session_not_found") => {
                    workspace.state.sessions.retain(|s| s.session_id != id);
                    workspace.state.other_views.remove(&id);
                }
                Err(e) => return Err(e),
            }
            Ok(())
        })
        .await?;
        Ok(read_other_views)
    }

    /// Send independent read-only requests together. Keep a bounded window on
    /// the control socket while continuing to collect workspace invalidations.
    async fn read_snapshots<T>(
        &mut self,
        mut requests: impl Iterator<Item = (T, &'static str, Value)>,
        mut apply: impl FnMut(&mut Self, T, Result<(u64, Value)>) -> Result<()>,
    ) -> Result<()> {
        let mut reads = FuturesUnordered::new();
        loop {
            while reads.len() < 16
                && let Some((key, method, payload)) = requests.next()
            {
                let id = self.request_id()?;
                let reply = self.socket.start_snapshot(id, method, payload)?;
                reads.push(async move { (key, reply.await) });
            }
            if reads.is_empty() {
                return Ok(());
            }
            tokio::select! {
                Some((key, reply)) = reads.next() => apply(self, key, reply)?,
                event = self.socket.next_event() => self.pending.observe(&event?),
            }
        }
    }

    fn keys_dirty(&self) -> bool {
        self.server_keymap == Some(true)
            && self.key_defaults.is_some()
            && self.pending.keymap_seq > self.keymap_at
    }

    fn metadata_dirty(&self) -> bool {
        self.pending.properties.iter().any(|(id, pending)| {
            self.properties_at.get(id).is_some_and(|snapshot| {
                pending
                    .iter()
                    .zip(snapshot)
                    .any(|(seq, at)| at.is_some_and(|at| *seq > at))
            })
        })
    }

    /// Wait for the next observable change. Call refresh to install the resulting snapshots.
    /// This method can be used as a cancellable branch in an event loop.
    pub async fn wait_for_change(&mut self) -> Result<()> {
        let undo_expiry = self
            .undo_attachments
            .values()
            .map(|held| held.values().copied().min().unwrap_or_else(Instant::now))
            .min();
        while self.pending.notifications.is_empty()
            && self.pending.block_events.is_empty()
            && self.pending.terminal_exits.is_empty()
            && self.pending.catalog_seq <= self.catalog_at
            && self.pending.changed_block_sessions.is_empty()
            && !self.view_dirty()
            && !self.keys_dirty()
            && self.pending.creators_generation <= self.creators_generation
            && (self.bootstrap_pending
                || !self.other_views_dirty()
                    && !self.metadata_dirty()
                    && (!self.state.server.supports_program_resume()
                        || self.pending.program_resumes.is_empty()))
        {
            let event = if let Some(deadline) = undo_expiry {
                if Instant::now() >= deadline {
                    break;
                }
                match timeout_at(deadline, self.socket.next_event()).await {
                    Ok(event) => event?,
                    Err(_) => break,
                }
            } else {
                self.socket.next_event().await?
            };
            self.pending.observe(&event);
        }
        Ok(())
    }

    pub fn take_notifications(&mut self) -> Vec<DesktopNotification> {
        self.pending.notifications.drain(..).collect()
    }

    pub fn take_block_events(&mut self) -> Vec<BlockEvent> {
        self.pending.block_events.drain(..).collect()
    }

    pub async fn refresh(&mut self) -> Result<()> {
        self.reconcile(false, false).await
    }

    pub(super) async fn select_session(&mut self, id: &str) -> Result<()> {
        let (_, mut attached) = self.rpc("session.attach", json!({"session_id":id})).await?;
        let view: SessionView = serde_json::from_value(attached["view"].take())
            .context("invalid Rex session attachment")?;
        ensure!(view.session_id == id, "wrong session in Rex attachment");
        if let Some(old) = self.state.view.replace(view)
            && old.session_id != id
        {
            // Rex remembers focus across detaches and suppresses repeated focus-in events.
            if let Some(block) = self.focused_terminal.take() {
                let (method, payload) =
                    Input::Focus(false).into_request(&old.session_id, &block)?;
                if let Err(error) = self.rpc(method, payload).await
                    && error.rejection().is_none()
                {
                    return Err(error);
                }
            }
            self.release_session(&old.session_id).await?;
            self.requested_ownership.clear();
        }
        Ok(())
    }

    /// A session may disappear between list and view/attach. In that case reread the catalog
    /// and choose a surviving session, including the empty-server case.
    pub(super) async fn reconcile(&mut self, mut list: bool, mut read_view: bool) -> Result<()> {
        for pass in 0..4 {
            for session in std::mem::take(&mut self.pending.changed_block_sessions) {
                if self
                    .state
                    .view
                    .as_ref()
                    .is_some_and(|view| view.session_id == session)
                {
                    read_view = true;
                } else {
                    self.state.other_views.remove(&session);
                }
            }
            if self.pending.creators_generation > self.creators_generation {
                let (_, creators) = self.rpc("block_creator.list", json!({})).await?;
                self.update_creators(&creators);
            }
            if list || self.pending.catalog_seq > self.catalog_at {
                let (seq, mut response) = self.rpc("session.list", json!({})).await?;
                let active_removed = self.state.replace_sessions(sessions(&mut response)?);
                self.catalog_at = seq;
                let live: HashSet<_> = self.state.sessions.iter().map(|s| &s.session_id).collect();
                self.pending.views.retain(|id, _| live.contains(id));
                self.state.other_views.retain(|id, _| live.contains(id));
                if active_removed {
                    self.requested_ownership.clear();
                }
                list = false;
            }

            let view_result = if let Some(view) = &self.state.view {
                if read_view || self.view_dirty() {
                    let id = view.session_id.clone();
                    match self.rpc("session.view", json!({"session_id":id})).await {
                        Ok((_, result)) => {
                            let next: SessionView = serde_json::from_value(result)
                                .context("invalid Rex session view")?;
                            ensure!(next.session_id == id, "wrong session in refreshed Rex view");
                            self.state.view = Some(next);
                            Ok(())
                        }
                        Err(error) => Err(error),
                    }
                } else {
                    Ok(())
                }
            } else if let Some(first) = self.state.sessions.first() {
                self.select_session(&first.session_id.clone()).await
            } else {
                Ok(())
            };
            if let Err(error) = view_result {
                if error.rejection().map(RequestRejected::code) == Some("session_not_found") {
                    if pass == 3 {
                        return Err(error);
                    }
                    list = true;
                    continue;
                }
                return Err(error);
            }
            read_view = false;
            if self.keys_dirty()
                && let Some(defaults) = self.key_defaults.clone()
            {
                self.configure_keys(defaults).await?;
            }
            if self.pending.catalog_seq > self.catalog_at || self.view_dirty() || self.keys_dirty()
            {
                continue;
            }

            if self.bootstrap_pending {
                return Ok(());
            }
            let read_other_views = self.refresh_other_views().await?;
            let read_other_metadata = self.refresh_metadata().await?;
            let read_other_resumes = self.refresh_program_resumes().await?;
            // Rex resolves unscoped operations in the last addressed session.
            if (read_other_views || read_other_metadata || read_other_resumes)
                && let Some(view) = &self.state.view
            {
                let id = view.session_id.clone();
                match self.rpc("session.view", json!({"session_id":id})).await {
                    Ok((_, result)) => {
                        let revision = result["revision"]
                            .as_u64()
                            .context("missing session revision")?;
                        let pending = self.pending.views.entry(id).or_default();
                        *pending = (*pending).max(revision);
                    }
                    Err(error)
                        if pass < 3
                            && error.rejection().map(RequestRejected::code)
                                == Some("session_not_found") =>
                    {
                        list = true;
                        continue;
                    }
                    Err(error) => return Err(error),
                }
                if self.view_dirty() {
                    continue;
                }
            }
            break;
        }
        self.expire_undo_attachments().await
    }

    /// Read each terminal property once, then refresh only the property that changed.
    /// Read-only block metadata can race a pane close. Its layout event reconciles placement.
    async fn refresh_metadata(&mut self) -> Result<bool> {
        let Some(view) = &self.state.view else {
            self.state.metadata.clear();
            self.requested_ownership.clear();
            self.properties_at.clear();
            self.pending.properties.clear();
            self.pending.program_status.clear();
            return Ok(false);
        };
        let ids: HashMap<&str, (&str, bool)> = std::iter::once(view)
            .chain(self.state.other_views.values())
            .flat_map(|v| {
                v.windows
                    .iter()
                    .flat_map(|w| &w.layers)
                    .flat_map(|l| &l.blocks)
                    .filter(|b| b.is_terminal() || b.creator_name == "com.superlogical.onboarding")
                    .map(|b| {
                        (
                            b.block_id.as_str(),
                            (
                                v.session_id.as_str(),
                                b.creator_name == "com.superlogical.onboarding",
                            ),
                        )
                    })
            })
            .collect();
        self.state
            .metadata
            .retain(|id, _| ids.contains_key(id.as_str()));
        self.properties_at
            .retain(|id, _| ids.contains_key(id.as_str()));
        self.pending
            .properties
            .retain(|id, _| ids.contains_key(id.as_str()));
        self.pending
            .program_status
            .retain(|id, _| ids.contains_key(id.as_str()));
        self.requested_ownership
            .retain(|id| ids.contains_key(id.as_str()));
        let mut dirty = Vec::new();
        for (id, (session_id, onboarding)) in ids {
            let fields = if onboarding {
                &[Property::OnboardingStep][..]
            } else {
                &Property::ALL[..]
            };
            let pending = self.pending.properties.get(id).copied().unwrap_or_default();
            let snapshot = self.properties_at.get(id).copied().unwrap_or_default();
            for &property in fields {
                let index = property as usize;
                if snapshot[index].is_some_and(|at| at >= pending[index]) {
                    continue;
                }
                dirty.push((
                    id.to_owned(),
                    session_id.to_owned(),
                    property,
                    pending[index],
                ));
            }
        }
        let read_other_metadata = dirty.iter().any(|(_, id, _, _)| id != &view.session_id);
        let requests = dirty
            .into_iter()
            .map(|(id, session_id, property, dirty_seq)| {
                let payload =
                    json!({"session_id":session_id, "block_id":id, "method":property.method()});
                ((id, property, dirty_seq), "block.method", payload)
            });
        self.read_snapshots(requests, |workspace, (id, property, dirty_seq), reply| {
            if property == Property::Status {
                workspace
                    .socket
                    .collect_events(|event| workspace.pending.observe(event));
            }
            let at = &mut workspace.properties_at.entry(id.clone()).or_default()[property as usize];
            let (seq, result) = match reply {
                Ok((seq, reply)) => {
                    *at = Some(seq);
                    (seq, reply)
                }
                Err(error) if error.rejection().is_some() => {
                    *at = Some(dirty_seq);
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            workspace
                .state
                .apply_property(&mut workspace.pending, &id, property, seq, &result)?;
            Ok(())
        })
        .await?;
        Ok(read_other_metadata)
    }

    async fn refresh_program_resumes(&mut self) -> Result<bool> {
        if !self.state.server.supports_program_resume() {
            self.pending.program_resumes.clear();
            return Ok(false);
        }
        let unsettled = self.pending.catalog_seq > self.catalog_at
            || self.view_dirty()
            || self.other_views_dirty();
        let active = self
            .state
            .view
            .as_ref()
            .map(|view| view.session_id.as_str());
        let ids: HashMap<_, _> = self
            .state
            .view
            .iter()
            .chain(self.state.other_views.values())
            .flat_map(|view| {
                view.windows
                    .iter()
                    .flat_map(|tab| &tab.layers)
                    .flat_map(|layer| &layer.blocks)
                    .filter(|block| block.creator_name == "com.superlogical.terminal")
                    .map(|block| (block.block_id.as_str(), view.session_id.as_str()))
            })
            .collect();
        self.state
            .program_resumes
            .retain(|id, _| ids.contains_key(id.as_str()));
        self.resume_at.retain(|id, _| ids.contains_key(id.as_str()));
        let mut requests = Vec::new();
        let mut read_other = false;
        if self.resume_available {
            for (&id, &session) in &ids {
                if !self.resume_at.contains_key(id)
                    && !self.pending.program_resumes.contains_key(id)
                {
                    read_other |= Some(session) != active;
                    let payload = json!({"session_id":session, "block_id":id, "args":{}});
                    requests.push((id.to_owned(), program_resume::METHOD, payload));
                }
            }
        }
        let mut events = Vec::new();
        for (id, update) in std::mem::take(&mut self.pending.program_resumes) {
            if ids.contains_key(id.as_str()) {
                events.push((id, update));
            } else if unsettled {
                self.pending.program_resumes.insert(id, update);
            }
        }
        for (id, (seq, summary)) in events {
            self.set_pane_resume(id, seq, summary);
        }
        self.read_snapshots(requests.into_iter(), |workspace, id, reply| {
            match reply {
                Ok((seq, payload)) => {
                    let summary = serde_json::from_value::<program_resume::ResumeRecords>(payload)
                        .ok()
                        .and_then(|records| records.summary(None));
                    workspace.set_pane_resume(id, seq, summary);
                }
                Err(error) if error.rejection().is_some() => {
                    workspace.set_pane_resume(id, 0, None);
                }
                Err(error) => return Err(error),
            }
            Ok(())
        })
        .await?;
        for (id, (seq, summary)) in std::mem::take(&mut self.pending.program_resumes) {
            if self.resume_at.contains_key(&id) {
                self.set_pane_resume(id, seq, summary);
            } else {
                self.pending.program_resumes.insert(id, (seq, summary));
            }
        }
        Ok(read_other)
    }

    fn set_pane_resume(&mut self, id: String, seq: u64, summary: Option<ProgramResumeSummary>) {
        if self.resume_at.get(&id).is_some_and(|at| *at >= seq) {
            return;
        }
        if let Some(summary) = summary {
            self.state.program_resumes.insert(id.clone(), summary);
        } else {
            self.state.program_resumes.remove(&id);
        }
        self.resume_at.insert(id, seq);
    }

    fn server_action_args(
        &self,
        action: &str,
        args: &Value,
        origin: &str,
        block_id: Option<&str>,
    ) -> Value {
        let mut request = json!({"action":action, "origin":origin});
        if !args.is_null() {
            request["args"] = args.clone();
        }
        if let Some(view) = &self.state.view {
            request["session_id"] = json!(view.session_id);
            if let Some(block) = block_id.or_else(|| {
                view.windows
                    .iter()
                    .find(|w| Some(&w.window_id) == view.active_window_id.as_ref())
                    .and_then(|w| w.focused_block_id.as_deref())
            }) {
                request["block_id"] = json!(block);
            }
        }
        request
    }

    pub fn begin_routed_action(
        &mut self,
        action: &str,
        args: &Value,
        origin: &str,
        block_id: Option<&str>,
        mut hosts: Vec<crate::connection::ScriptHost>,
    ) -> Result<(u64, tokio::sync::oneshot::Receiver<Result<Value>>)> {
        if !self.state.server.same_account_server_peer
            || !matches!(origin, "key" | "palette")
            || action.contains('.')
        {
            hosts.clear();
        }
        let id = self.request_id()?;
        let request = self.server_action_args(action, args, origin, block_id);
        Ok((id, self.socket.start_script(id, request, hosts)?))
    }

    pub async fn finish_server_action(&mut self, reply: Value) -> Result<()> {
        if let Some(actions) = reply["client_actions"].as_array() {
            self.client_actions
                .extend(actions.iter().filter_map(|item| {
                    Some((item["action"].as_str()?.to_owned(), item["args"].clone()))
                }));
        }
        self.reconcile(true, true).await
    }

    /// Interactive viewers record a deliberate session switch in Rex's shared
    /// focus history. Observer connections continue to attach without focusing.
    pub async fn enable_focus_history(&mut self) -> Result<()> {
        self.track_session_selection = true;
        self.record_selection().await
    }

    pub fn begin_focus_history(
        &mut self,
    ) -> Result<Option<impl Future<Output = Result<()>> + use<>>> {
        self.track_session_selection = true;
        let target = self.state.view.as_ref().and_then(|view| {
            view.active_window_id
                .as_ref()
                .map(|window| (view.session_id.clone(), FocusTarget::Tab(window.clone())))
        });
        target
            .map(|(session, window)| self.begin_focus(&session, &window))
            .transpose()
    }

    pub(super) async fn record_selection(&mut self) -> Result<()> {
        if let Some(view) = &self.state.view
            && let Some(window) = &view.active_window_id
        {
            self.rpc(
                "session.focus_window",
                json!({"session_id":view.session_id,"window_id":window}),
            )
            .await?;
        }
        Ok(())
    }

    async fn reverse_focus(&mut self, action: HistoryAction) -> Result<()> {
        let view = self
            .state
            .view
            .as_ref()
            .ok_or_else(RequestRejected::no_selection)?;
        let Some(window) = view
            .windows
            .iter()
            .find(|w| Some(&w.window_id) == view.active_window_id.as_ref())
        else {
            return Ok(());
        };
        let mut args = action.request(&view.session_id, &window.window_id);
        if let Some(walk) = &self.history_walk
            && action == walk.action
            && window.focused_block_id.as_ref() == Some(&walk.block)
        {
            args["cursor"] = json!(walk.cursor);
        } else {
            self.history_walk = None;
        }
        let (_, result) = self.rpc("focus_history.reverse", args).await?;
        let result: Reversal =
            serde_json::from_value(result).context("invalid Rex focus history response")?;
        if !result.reversed {
            return Ok(());
        }
        let id = result
            .session_id
            .context("reversed focus omitted session")?;
        if self.state.view.as_ref().is_none_or(|v| v.session_id != id) {
            self.select_session(&id).await?;
        }
        self.reconcile(true, true).await?;
        self.history_walk = if let HistoryAction::Back(_) = action {
            Some(Walk {
                action,
                block: result.block_id.context("reversed focus omitted block")?,
                cursor: result.cursor.context("reversed focus omitted cursor")?,
            })
        } else {
            None
        };
        Ok(())
    }

    fn terminal_directory_source(
        &self,
        action: &WorkspaceAction,
    ) -> Option<TerminalDirectorySource> {
        let view = self.state.view.as_ref()?;
        let block_id = match action {
            WorkspaceAction::Split { block_id, .. } => block_id,
            WorkspaceAction::NewSession
            | WorkspaceAction::NewWindow
            | WorkspaceAction::NewFloating { .. } => {
                let window_id = match action {
                    WorkspaceAction::NewFloating { window_id, .. } => window_id,
                    _ => view.active_window_id.as_ref()?,
                };
                &view
                    .windows
                    .iter()
                    .find(|window| window.window_id == *window_id)?
                    .title_block()?
                    .block_id
            }
            _ => return None,
        };
        Some(TerminalDirectorySource {
            session_id: view.session_id.clone(),
            block_id: block_id.clone(),
        })
    }

    async fn terminal_layout_from(
        &mut self,
        startup: Option<&[String]>,
        source: Option<&TerminalDirectorySource>,
    ) -> Result<Value> {
        let mut layout = terminal_layout(startup)?;
        let Some(source) = source else {
            return Ok(layout);
        };
        if self
            .check_terminal(&source.session_id, &source.block_id)
            .is_err()
        {
            return Ok(layout);
        }
        let process = match self
            .rpc(
                "block.method",
                json!({"session_id":source.session_id,"block_id":source.block_id,"method":Property::Process.method()}),
            )
            .await
        {
            Ok((_, process)) => process,
            Err(error) if error.rejection().is_some() => return Ok(layout),
            Err(error) => return Err(error),
        };
        if let Some(cwd) = ["foreground", "child"]
            .into_iter()
            .filter_map(|source| process[source]["cwd"].as_str())
            .find(|path| !path.is_empty() && !path.contains('\0'))
        {
            layout["block"]["options"]["cwd"] = json!(cwd);
        }
        Ok(layout)
    }

    pub async fn apply(&mut self, action: WorkspaceAction) -> Result<()> {
        self.apply_inner(action, None).await
    }

    /// Detached windows choose their own tab without changing the session's
    /// shared focus. Only the creating RPC can identify that tab reliably.
    pub async fn apply_with_local_tabs(
        &mut self,
        action: WorkspaceAction,
    ) -> Result<Option<String>> {
        let mut created = None;
        self.apply_inner(action, Some(&mut created)).await?;
        Ok(created)
    }

    async fn apply_inner(
        &mut self,
        action: WorkspaceAction,
        local_tab: Option<&mut Option<String>>,
    ) -> Result<()> {
        use WorkspaceAction::*;
        let (action, source) = match action {
            WithDirectorySource(action, source) => (*action, Some(source)),
            action => (action, None),
        };
        let (action, startup) = match action {
            WithStartupCommand(inner, argv) => {
                ensure!(
                    matches!(
                        *inner,
                        NewSession
                            | NewSessionWithLayout(_)
                            | NewWindow
                            | NewWindowIn(_)
                            | NewFloating { .. }
                            | Split { .. }
                            | ToggleScratchpad(_)
                    ),
                    "Startup command is only valid when creating a terminal"
                );
                (*inner, Some(argv))
            }
            other => (other, None),
        };
        let (target_session, action) = match action {
            ForSession { session_id, action } => {
                ensure!(
                    matches!(
                        *action,
                        CloseWindow(_) | RenameSession(_) | RenameWindow { .. }
                    ),
                    "Only closing tabs and renaming sessions or tabs support an explicit session"
                );
                (Some(session_id), *action)
            }
            other => (None, other),
        };
        ensure!(
            source.is_none() || matches!(action, NewSession | NewWindow | NewFloating { .. }),
            "Directory source is only valid when creating a plain terminal"
        );
        if let History(step) = action {
            return self.reverse_focus(step).await;
        }
        self.history_walk = None;
        let source = source.unwrap_or_else(|| self.terminal_directory_source(&action));
        match action {
            UndoClose => return self.undo_close().await,
            Layout(action) => return self.apply_layout(action).await,
            ToggleScratchpad(request) => {
                return self.toggle_scratchpad(request, startup.as_deref()).await;
            }
            ReloadConfig => {
                let (_, result) = self.rpc("server.config_reload", json!({})).await?;
                if let Some(defaults) = self.key_defaults.clone() {
                    self.configure_keys(defaults).await?;
                }
                // A malformed config still returns a successful RPC and a new
                // generation. Rex keeps the last valid bindings in that case.
                if let Some(issues) = result["diagnostics"].as_array() {
                    let errors: Vec<_> = issues
                        .iter()
                        .filter(|issue| issue["severity"] == "error")
                        .map(|issue| {
                            issue["message"]
                                .as_str()
                                .unwrap_or("Invalid Rex configuration")
                        })
                        .collect();
                    if !errors.is_empty() {
                        return Err(RequestRejected::local("bad_config", &errors.join("\n")).into());
                    }
                }
                return Ok(());
            }
            PerformServer {
                action,
                args,
                origin,
                block_id,
            } => {
                let request = self.server_action_args(&action, &args, &origin, block_id.as_deref());
                let (_, reply) = self.rpc("client.action", request).await?;
                return self.finish_server_action(reply).await;
            }
            Refresh => return self.reconcile(true, true).await,
            SetFloatingGroup { layers, minimized } => {
                let session = self
                    .state
                    .view
                    .as_ref()
                    .ok_or_else(RequestRejected::no_selection)?
                    .session_id
                    .clone();
                for layer in layers {
                    self.rpc("session.set_layer_state", json!({"session_id":session,"layer_id":layer,"state":if minimized {"minimized"} else {"normal"}})).await?;
                }
                return self.reconcile(false, true).await;
            }
            NewSessionWithLayout(spec) => {
                let mut session = session_layout::RexLayoutSession::Attached(self);
                session_layout::create_session(&mut session, &spec, startup.as_deref()).await?;
                return Ok(());
            }
            NewSession => {
                let layout = self
                    .terminal_layout_from(startup.as_deref(), source.as_ref())
                    .await?;
                let (_, result) = self
                    .rpc(
                        "session.create",
                        json!({"initial_windows":[{"layout":layout}]}),
                    )
                    .await?;
                let id = result["session_id"]
                    .as_str()
                    .context("new Rex session omitted its ID")?;
                self.select_session(id).await?;
                self.record_selection().await?;
                return self.reconcile(true, false).await;
            }
            SelectSession(id) => {
                self.select_session(&id).await?;
                if self.track_session_selection {
                    self.record_selection().await?;
                }
                return self.reconcile(true, false).await;
            }
            MoveSession {
                session_id,
                before_session_id,
            } => {
                self.rpc(
                    "session.move",
                    json!({"session_id":session_id,"before_session_id":before_session_id}),
                )
                .await?;
                return self.reconcile(true, false).await;
            }
            _ => (),
        }
        let (method, mut args) = match action {
            NewWindow => (
                "session.new_window",
                json!({"layout":self.terminal_layout_from(startup.as_deref(), source.as_ref()).await?}),
            ),
            NewWindowIn(cwd) => {
                let mut layout = terminal_layout(startup.as_deref())?;
                layout["block"]["options"]["cwd"] = json!(cwd);
                ("session.new_window", json!({"layout":layout}))
            }
            FocusWindow(id) => ("session.focus_window", json!({"window_id":id})),
            MoveWindow {
                window_id,
                before_window_id,
            } => (
                "session.move_window",
                json!({"window_id":window_id,"before_window_id":before_window_id}),
            ),
            FocusBlock(id) => ("session.focus_block", json!({"block_id":id})),
            FloatBlock { block_id, bounds } => (
                "session.float_block",
                json!({"block_id":block_id,"bounds":bounds}),
            ),
            DetachBlock(id) => ("session.detach_block", json!({"block_id":id})),
            DockBlock { block_id, anchor } => (
                "session.move_block",
                json!({"block_id":block_id,"anchor_block_id":anchor}),
            ),
            NewFloating { window_id, bounds } => (
                "session.new_layer",
                json!({"window_id":window_id,"bounds":bounds,
                    "layout":self.terminal_layout_from(startup.as_deref(), source.as_ref()).await?,"focus":true}),
            ),
            SetFloating {
                layer_id,
                minimized,
                focus,
            } => (
                "session.set_layer_state",
                json!({"layer_id":layer_id,"state":if minimized {"minimized"} else {"normal"},"focus":focus}),
            ),
            RaiseLayer(layer_id) => ("session.raise_layer", json!({"layer_id":layer_id})),
            LowerLayer(layer_id) => ("session.lower_layer", json!({"layer_id":layer_id})),
            CloseLayer(layer_id) => ("session.close_layer", json!({"layer_id":layer_id})),
            ResizeFloating { layer_id, bounds } => (
                "session.resize_layer",
                json!({"layer_id":layer_id,"bounds":bounds}),
            ),
            FocusDirection(dir) => {
                let direction = match dir {
                    Direction::Left => "left",
                    Direction::Right => "right",
                    Direction::Up => "up",
                    Direction::Down => "down",
                };
                ("session.focus_direction", json!({"direction":direction}))
            }
            Split {
                block_id,
                direction,
            } => {
                let layout = self
                    .terminal_layout_from(startup.as_deref(), source.as_ref())
                    .await?;
                (
                    "session.new_split",
                    split_payload(&block_id, direction, layout),
                )
            }
            SplitBlock {
                block_id,
                direction,
                flavor,
                options,
            } => (
                "session.new_split",
                split_payload(
                    &block_id,
                    direction,
                    json!({"block":{"flavor":flavor,"options":options}}),
                ),
            ),
            ResizeSplit {
                direction,
                before,
                after,
                ratio,
            } => {
                let direction = match direction {
                    Direction::Left | Direction::Right => "horizontal",
                    Direction::Up | Direction::Down => "vertical",
                };
                (
                    "session.resize_pane",
                    json!({"direction":direction,"before_block_id":before,"after_block_id":after,"ratio":ratio}),
                )
            }
            ZoomBlock(id) => ("session.zoom_block", json!({"block_id":id})),
            CloseBlock(id) => ("block.close", json!({"block_id":id})),
            CloseWindow(id) => ("session.close_window", json!({"window_id":id})),
            RenameSession(label) => ("session.set_label", json!({"label":label})),
            RenameWindow { window_id, label } => (
                "session.set_window_label",
                json!({"window_id":window_id,"label":label}),
            ),
            RenameBlock { block_id, label } => (
                "session.set_block_label",
                json!({"block_id":block_id,"label":label}),
            ),
            Refresh
            | ReloadConfig
            | Layout(_)
            | ToggleScratchpad(_)
            | WithStartupCommand(..)
            | WithDirectorySource(..)
            | ForSession { .. }
            | NewSession
            | NewSessionWithLayout(_)
            | SelectSession(_)
            | MoveSession { .. }
            | UndoClose
            | PerformServer { .. }
            | SetFloatingGroup { .. }
            | History(_) => unreachable!(),
        };
        let id = target_session
            .as_deref()
            .or_else(|| {
                self.state
                    .view
                    .as_ref()
                    .map(|view| view.session_id.as_str())
            })
            .ok_or_else(RequestRejected::no_selection)?;
        args["session_id"] = json!(id);
        let active = self.state.view.as_ref().is_some_and(|v| v.session_id == id);
        if matches!(method, "block.close" | "session.close_window") {
            self.undoable_close(method, args).await?;
        } else if method == "session.new_window"
            && let Some(created) = local_tab
        {
            args["focus"] = json!(false);
            let (_, reply) = self.rpc(method, args).await?;
            *created = Some(
                reply["window_id"]
                    .as_str()
                    .context("new Rex tab omitted its ID")?
                    .to_owned(),
            );
        } else {
            self.rpc(method, args).await?;
        }
        if !active && let Some(id) = target_session {
            self.state.other_views.remove(&id);
        }
        self.reconcile(method == "session.set_label", active).await
    }

    pub async fn close(&mut self) -> Result<()> {
        self.socket.close().await
    }

    pub fn set_undo_close_seconds(&mut self, seconds: u64) {
        self.undo_close_seconds = seconds.min(MAX_UNDO_CLOSE_SECS);
    }

    pub(super) async fn undoable_close(
        &mut self,
        method: &'static str,
        mut args: Value,
    ) -> Result<()> {
        if self.undo_close_seconds == 0 || !self.state.server.supports_undo_close() {
            self.rpc(method, args).await?;
            return Ok(());
        }
        let session = args["session_id"]
            .as_str()
            .context("Close has no session ID")?
            .to_owned();
        let inactive = self
            .state
            .view
            .as_ref()
            .is_none_or(|view| view.session_id != session);
        let attached_for_close = inactive && !self.undo_attachments.contains_key(&session);
        if attached_for_close {
            self.rpc("session.attach", json!({"session_id":session}))
                .await?;
        }
        let seconds = if self.socket.revision() >= revision::TIMED_UNDO_CLOSE {
            args["undoable_for_secs"] = json!(self.undo_close_seconds);
            self.undo_close_seconds
        } else {
            args["undoable"] = json!(true);
            DEFAULT_UNDO_CLOSE_SECS
        };
        let target = args["block_id"]
            .as_str()
            .or_else(|| args["window_id"].as_str())
            .map(str::to_owned);
        let closed = self.rpc(method, args).await;
        if closed.is_ok()
            && let Some(target) = target
        {
            // Leave time for an undo sent just before the server's deadline.
            let deadline = Instant::now() + Duration::from_secs(seconds + 5);
            self.undo_attachments
                .entry(session)
                .or_default()
                .insert(target, deadline);
            return Ok(());
        }
        if attached_for_close {
            let detached = self.release_session(&session).await;
            if detached.is_err() {
                self.undo_attachments.entry(session).or_default();
            }
            closed?;
            return detached;
        }
        closed.map(|_| ())
    }

    async fn release_session(&mut self, session: &str) -> Result<()> {
        // Detaching frees the client's undoable panes. While those are held,
        // give up ownership of all blocks so other viewers can resize them.
        let method = if self
            .undo_attachments
            .get(session)
            .is_some_and(|held| !held.is_empty())
        {
            "session.disown_block"
        } else {
            "session.detach"
        };
        match self.rpc(method, json!({"session_id":session})).await {
            Ok(_) => Ok(()),
            Err(error)
                if matches!(
                    error.rejection().map(RequestRejected::code),
                    Some("not_found" | "session_not_found")
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    async fn expire_undo_attachments(&mut self) -> Result<()> {
        let now = Instant::now();
        for held in self.undo_attachments.values_mut() {
            held.retain(|_, deadline| *deadline > now);
        }
        while let Some(session) = self
            .undo_attachments
            .iter()
            .find_map(|(id, held)| held.is_empty().then(|| id.clone()))
        {
            if self
                .state
                .view
                .as_ref()
                .is_none_or(|view| view.session_id != session)
                && self.state.sessions.iter().any(|s| s.session_id == session)
            {
                self.release_session(&session).await?;
            }
            self.undo_attachments.remove(&session);
        }
        Ok(())
    }

    async fn undo_close(&mut self) -> Result<()> {
        if !self.state.server.supports_undo_close() {
            return Err(RequestRejected::local(
                "not_supported",
                "Rex server does not support Undo Close",
            )
            .into());
        }
        let (_, result) = self.rpc("client.undo_close", json!({})).await?;
        let session = result["session_id"]
            .as_str()
            .context("Rex did not return the reopened session")?;
        if let Some(held) = self.undo_attachments.get_mut(session) {
            for id in ["window_id", "block_id"]
                .into_iter()
                .filter_map(|key| result[key].as_str())
            {
                held.remove(id);
            }
        }
        if self
            .state
            .view
            .as_ref()
            .is_none_or(|view| view.session_id != session)
        {
            self.select_session(session).await?;
        }
        self.reconcile(true, true).await
    }
}

pub(super) fn split_payload(block_id: &str, direction: Direction, layout: Value) -> Value {
    let (direction, side) = direction.split_position();
    let mut args = json!({"anchor_id":block_id,"direction":direction,"side":side,"focus":true});
    args["layout"] = layout;
    args
}
