use super::{
    api::{self, BlockMount, Routes},
    config::{Fingerprint, InvalidPlugin, read_bars, read_plugin_config, resolve_plugin_config},
    manifest::{BarsConfig, PluginManifest, SubscriptionKind, SurfaceSpec},
    protocol::{
        API_VERSION, BlockTarget, HostToPlugin, MAX_MESSAGE_BYTES, PluginToHost, UiNode,
        parse_message,
    },
};
use futures_util::stream::{FuturesUnordered, StreamExt};
use rex_api::workspace::BlockEvent;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::{mpsc, oneshot, watch},
};

mod config_watch;
use config_watch::ConfigWatch;
mod lifecycle;
use lifecycle::{reconcile_plugins, stop_plugins};
#[cfg(test)]
mod config_test;

const PIPE_WRITE_TIMEOUT: Duration = Duration::from_millis(750);
pub(crate) type WorkspaceEvents = HashMap<SubscriptionKind, Value>;

const MAX_STDERR_BYTES: usize = 32 * 1024;
const MAX_API_CALLS: usize = 8;
const MAX_CONSECUTIVE_CRASHES: u32 = 5;
const MIN_RENDER_INTERVAL: Duration = Duration::from_millis(16);
const CONFIG_DEBOUNCE: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PluginStatus {
    Disabled,
    Starting,
    Running,
    BackingOff,
    Failed,
}

#[derive(Clone, Debug)]
pub(crate) struct RenderedBlock {
    pub(crate) surface: String,
    pub(crate) tree: Arc<UiNode>,
}

#[derive(Clone, Debug)]
pub(crate) struct PluginRuntimeState {
    pub(crate) manifest: PluginManifest,
    pub(crate) config: Value,
    pub(crate) config_error: Option<String>,
    pub(crate) status: PluginStatus,
    pub(crate) restarts: u32,
    pub(crate) last_error: Option<String>,
    pub(crate) stderr_tail: String,
    pub(crate) surfaces: HashMap<String, Arc<UiNode>>,
    pub(crate) titles: HashMap<String, String>,
    pub(crate) block_surfaces: HashMap<BlockTarget, RenderedBlock>,
}

impl PluginRuntimeState {
    pub(crate) fn title<'a>(&'a self, spec: &'a SurfaceSpec) -> &'a str {
        self.titles
            .get(&spec.id)
            .map(String::as_str)
            .unwrap_or_else(|| spec.display_title(&self.manifest.name))
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PluginSnapshot {
    pub(crate) bars: BarsConfig,
    pub(crate) bars_error: Option<String>,
    pub(crate) watcher_error: Option<String>,
    pub(crate) invalid_plugins: Vec<InvalidPlugin>,
    pub(crate) plugins: Vec<PluginRuntimeState>,
}

impl PluginSnapshot {
    fn apply_bars(&mut self, bars: anyhow::Result<BarsConfig>) {
        match bars {
            Ok(bars) => {
                self.bars = bars;
                self.bars_error = None;
            }
            Err(error) => self.bars_error = Some(format!("{error:#}")),
        }
    }

    pub(crate) fn has_block_renderers(&self) -> bool {
        self.has_slot(super::manifest::Slot::BlockRenderer)
    }

    pub(crate) fn block_renderer(
        &self,
        creator: &str,
    ) -> Option<(&PluginRuntimeState, &SurfaceSpec)> {
        self.plugins
            .iter()
            .filter(|plugin| plugin.manifest.enabled)
            .find_map(|plugin| {
                let spec = plugin.manifest.surfaces.iter().find(|spec| {
                    spec.slot == super::manifest::Slot::BlockRenderer
                        && spec.creator.as_deref() == Some(creator)
                })?;
                Some((plugin, spec))
            })
    }

    pub(crate) fn has_slot(&self, slot: super::manifest::Slot) -> bool {
        self.plugins.iter().any(|plugin| {
            plugin.manifest.enabled
                && plugin
                    .manifest
                    .surfaces
                    .iter()
                    .any(|surface| surface.slot == slot)
        })
    }

    pub(crate) fn has_bars(&self, slot: super::manifest::Slot) -> bool {
        use super::manifest::Slot;
        match slot {
            Slot::TopBar if !self.bars.top_bar.is_empty() => true,
            Slot::BottomBar if !self.bars.bottom_bar.is_empty() => true,
            _ => self.has_slot(slot),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum HostEffect {
    RexAction {
        plugin_id: String,
        action: String,
        args: Value,
    },
    SurfaceControl {
        plugin_id: String,
        surface_id: String,
        action: super::protocol::SurfaceControlAction,
    },
    Notify {
        title: String,
        body: String,
    },
}

pub(crate) enum SupervisorCommand {
    UiEvent {
        plugin_id: String,
        surface_id: String,
        target: Option<BlockTarget>,
        event: String,
        payload: Value,
    },
    ServerBlockEvents {
        socket: PathBuf,
        events: Vec<BlockEvent>,
    },
    RefreshConfigs,
    Reload,
    ReconcileDisk,
}

#[derive(Clone)]
pub(crate) struct SharedStore {
    snapshot: Arc<RwLock<Arc<PluginSnapshot>>>,
    effects: async_channel::Sender<HostEffect>,
    changed: async_channel::Sender<()>,
    routes: watch::Receiver<Routes>,
}

impl SharedStore {
    fn mutate(&self, f: impl FnOnce(&mut PluginSnapshot) -> bool) {
        let mut guard = self
            .snapshot
            .write()
            .unwrap_or_else(|error| error.into_inner());
        let mut next = (**guard).clone();
        if !f(&mut next) {
            return;
        }
        *guard = Arc::new(next);
        drop(guard);
        let _ = self.changed.try_send(());
    }

    pub(crate) fn snapshot(&self) -> Arc<PluginSnapshot> {
        self.snapshot
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn set_watcher_error(&self, error: Option<String>) {
        self.mutate(|snapshot| {
            let changed = snapshot.watcher_error != error;
            snapshot.watcher_error = error;
            changed
        });
    }
}

pub(super) struct SupervisorHandle {
    pub(super) store: SharedStore,
    pub(super) commands: mpsc::Sender<SupervisorCommand>,
    pub(super) workspace: watch::Sender<WorkspaceEvents>,
    pub(super) routes: watch::Sender<Routes>,
    pub(super) shutdown: oneshot::Sender<()>,
    pub(super) stopped: oneshot::Receiver<()>,
    pub(super) changed: async_channel::Receiver<()>,
    pub(super) effects: async_channel::Receiver<HostEffect>,
}

pub(super) struct Supervisor {
    store: SharedStore,
    commands: mpsc::Receiver<SupervisorCommand>,
    workspace: watch::Receiver<WorkspaceEvents>,
    shutdown: oneshot::Receiver<()>,
    finished: oneshot::Sender<()>,
}

impl Supervisor {
    /// The client can publish initial workspace state before the worker starts.
    pub(super) fn pair() -> (SupervisorHandle, Self) {
        let (cmd_tx, cmd_rx) = mpsc::channel(128);
        let (workspace_tx, workspace_rx) = watch::channel(WorkspaceEvents::new());
        let (routes, route_updates) = watch::channel(Routes::default());
        let (shutdown, quit) = oneshot::channel();
        let (finished, stopped) = oneshot::channel();
        let (changed_tx, changed_rx) = async_channel::bounded(1);
        let (effects_tx, effects_rx) = async_channel::bounded(128);
        let store = SharedStore {
            snapshot: Arc::new(RwLock::new(Arc::new(PluginSnapshot::default()))),
            effects: effects_tx,
            changed: changed_tx,
            routes: route_updates,
        };
        let handle = SupervisorHandle {
            store: store.clone(),
            commands: cmd_tx,
            workspace: workspace_tx,
            routes,
            shutdown,
            stopped,
            changed: changed_rx,
            effects: effects_rx,
        };
        let supervisor = Self {
            store,
            commands: cmd_rx,
            workspace: workspace_rx,
            shutdown: quit,
            finished,
        };
        (handle, supervisor)
    }

    pub(super) async fn run(self, dir: PathBuf) {
        run_supervisor(
            dir,
            self.store,
            self.commands,
            self.workspace,
            self.shutdown,
        )
        .await;
        // The watcher and command receiver must be gone before shutdown completes.
        let _ = self.finished.send(());
    }
}

struct RunningPlugin {
    inbox: mpsc::Sender<PluginInput>,
    config: watch::Sender<Value>,
    shutdown: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<()>,
}

enum PluginInput {
    UiEvent(HostToPlugin),
    BlockEvents {
        socket: PathBuf,
        events: Vec<BlockEvent>,
    },
}

async fn run_supervisor(
    dir: PathBuf,
    store: SharedStore,
    mut commands: mpsc::Receiver<SupervisorCommand>,
    workspace: watch::Receiver<WorkspaceEvents>,
    mut shutdown: oneshot::Receiver<()>,
) {
    let mut running = HashMap::new();
    let (changed, mut changes) = watch::channel(());
    let (errors, mut watcher_errors) = watch::channel(String::new());
    let mut watcher = ConfigWatch::new(changed, errors);
    refresh_watcher(&mut watcher, &dir, &store, false).await;
    let Some(mut applied) = read_fingerprint(&dir).await else {
        return;
    };
    let mut pending = None;
    reload_bars(&store, &dir).await;
    reconcile_plugins(&store, &workspace, &mut running, None, &applied).await;
    let mut clock = tokio::time::interval(Duration::from_secs(60));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let into_minute = time::OffsetDateTime::now_utc()
        .unix_timestamp_nanos()
        .rem_euclid(60_000_000_000) as u64;
    clock
        .reset_at(tokio::time::Instant::now() + Duration::from_nanos(60_000_000_000 - into_minute));
    loop {
        let command = tokio::select! {
            biased;
            _ = &mut shutdown => break,
            command = commands.recv() => match command {
                Some(command) => command,
                None => break,
            },
            Ok(()) = watcher_errors.changed() => {
                store.set_watcher_error(Some(watcher_errors.borrow_and_update().clone()));
                continue;
            }
            Ok(()) = changes.changed() => {
                pending = Some(tokio::time::Instant::now() + CONFIG_DEBOUNCE);
                continue;
            }
            _ = async {
                if let Some(deadline) = pending {
                    tokio::time::sleep_until(deadline).await;
                }
            }, if pending.is_some() => SupervisorCommand::ReconcileDisk,
            _ = clock.tick() => {
                if store.snapshot().bars.uses_clock() {
                    let _ = store.changed.try_send(());
                }
                continue;
            }
        };
        match command {
            SupervisorCommand::RefreshConfigs => reload_configs(&store, &running).await,
            SupervisorCommand::UiEvent {
                plugin_id,
                surface_id,
                target,
                event,
                payload,
            } => {
                if let Some(plugin) = running.get(&plugin_id) {
                    let _ = plugin
                        .inbox
                        .try_send(PluginInput::UiEvent(HostToPlugin::UiEvent {
                            surface_id,
                            target,
                            event,
                            payload,
                        }));
                }
            }
            SupervisorCommand::Reload | SupervisorCommand::ReconcileDisk => {
                pending = None;
                let reload_all = matches!(command, SupervisorCommand::Reload);
                let retry = reload_all && store.snapshot().watcher_error.is_some();
                refresh_watcher(&mut watcher, &dir, &store, retry).await;
                let Some(current) = read_fingerprint(&dir).await else {
                    break;
                };
                if reload_all || current.manifests != applied.manifests {
                    reconcile_plugins(
                        &store,
                        &workspace,
                        &mut running,
                        (!reload_all).then_some(&applied),
                        &current,
                    )
                    .await;
                }
                if reload_all || current.bars != applied.bars {
                    reload_bars(&store, &dir).await;
                }
                if !reload_all && current.configs != applied.configs {
                    reload_configs(&store, &running).await;
                }
                applied = current;
            }
            SupervisorCommand::ServerBlockEvents { socket, events } => {
                let routes = store.routes.borrow();
                let mut deliveries: HashMap<&str, Vec<BlockEvent>> = HashMap::new();
                for event in events {
                    let target = BlockTarget {
                        session_id: event.session.clone(),
                        block_id: event.block.clone(),
                    };
                    if let Some(mount) = routes.blocks.get(&target)
                        && matches_event(mount, &socket, &event.creator)
                    {
                        deliveries.entry(&mount.plugin).or_default().push(event);
                    }
                }
                for (id, events) in deliveries {
                    if let Some(plugin) = running.get(id) {
                        let _ = plugin.inbox.try_send(PluginInput::BlockEvents {
                            socket: socket.clone(),
                            events,
                        });
                    }
                }
            }
        }
    }
    stop_plugins(running.into_values()).await;
}

async fn refresh_watcher(watcher: &mut ConfigWatch, dir: &Path, store: &SharedStore, retry: bool) {
    match watcher.refresh(dir, retry).await {
        Ok(true) => store.set_watcher_error(None),
        Ok(false) => {}
        Err(error) => store.set_watcher_error(Some(format!("{error:#}"))),
    }
}

async fn read_fingerprint(dir: &Path) -> Option<Fingerprint> {
    let dir = dir.to_owned();
    match tokio::task::spawn_blocking(move || Fingerprint::read(&dir)).await {
        Ok(fingerprint) => Some(fingerprint),
        Err(error) => {
            eprintln!("Rexorz could not scan plugins: {error}");
            None
        }
    }
}

fn matches_event(mount: &BlockMount, socket: &Path, creator: &str) -> bool {
    mount.endpoint.socket == socket && mount.creator == creator
}

async fn reload_configs(store: &SharedStore, running: &HashMap<String, RunningPlugin>) {
    let snapshot = store.snapshot();
    let Ok(updates) = tokio::task::spawn_blocking(move || {
        snapshot
            .plugins
            .iter()
            .map(|plugin| {
                (
                    plugin.manifest.id.clone(),
                    read_plugin_config(&plugin.manifest)
                        .map(|values| resolve_plugin_config(&plugin.manifest, &values)),
                )
            })
            .collect::<Vec<_>>()
    })
    .await
    else {
        return;
    };
    store.mutate(|snapshot| {
        let mut changed = false;
        for (id, update) in updates {
            if let Some(plugin) = snapshot
                .plugins
                .iter_mut()
                .find(|plugin| plugin.manifest.id == id)
            {
                let error = match update {
                    Ok(config) => {
                        if plugin.config != config {
                            if let Some(process) = running.get(&id) {
                                process.config.send_replace(config.clone());
                            }
                            plugin.config = config;
                            changed = true;
                        }
                        None
                    }
                    Err(error) => Some(format!("{error:#}")),
                };
                changed |= plugin.config_error != error;
                plugin.config_error = error;
            }
        }
        changed
    });
}

async fn reload_bars(store: &SharedStore, dir: &Path) {
    let dir = dir.to_owned();
    let bars = tokio::task::spawn_blocking(move || read_bars(&dir))
        .await
        .map_err(anyhow::Error::from)
        .and_then(|result| result);
    store.mutate(|snapshot| {
        snapshot.apply_bars(bars);
        true
    });
}

async fn supervise_plugin(
    manifest: PluginManifest,
    store: SharedStore,
    mut inbox: mpsc::Receiver<PluginInput>,
    mut workspace: watch::Receiver<WorkspaceEvents>,
    mut config: watch::Receiver<Value>,
    mut shutdown: oneshot::Receiver<()>,
) {
    let mut consecutive_crashes = 0u32;
    let mut backoff = Duration::from_secs(1);

    loop {
        let started = Instant::now();
        update_plugin(&store, &manifest.id, |state| {
            state.status = PluginStatus::Starting;
            true
        });

        let mut cmd = Command::new(&manifest.command[0]);
        cmd.args(&manifest.command[1..])
            .current_dir(&manifest.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(error) => {
                let message = format!("failed to start plugin: {error}");
                update_plugin(&store, &manifest.id, |state| {
                    state.status = PluginStatus::Failed;
                    state.last_error = Some(message);
                    true
                });
                return;
            }
        };

        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            update_plugin(&store, &manifest.id, |state| {
                state.status = PluginStatus::Failed;
                state.last_error = Some("plugin stdio pipes unavailable".into());
                true
            });
            return;
        };

        update_plugin(&store, &manifest.id, |state| {
            state.status = PluginStatus::Running;
            state.last_error = None;
            true
        });

        let mut current = workspace.borrow_and_update().clone();
        let state = Value::Object(
            current
                .iter()
                .filter(|(kind, _)| manifest.subscriptions.wants(**kind))
                .map(|(kind, data)| (kind.as_str().to_owned(), data.clone()))
                .collect(),
        );
        let hello = HostToPlugin::Hello {
            api_version: API_VERSION,
            plugin_id: manifest.id.clone(),
            state,
            config: config.borrow_and_update().clone(),
        };

        let mut stderr = stderr;
        let mut stderr_tail = VecDeque::new();
        let mut stderr_buf = [0u8; 2048];
        let mut stderr_open = true;
        let mut stderr_flush = None;

        let mut lines = BufReader::new(stdout);
        let mut raw_line = Vec::new();
        let mut tick = manifest
            .subscriptions
            .interval_ms()
            .map(|ms| tokio::time::interval(Duration::from_millis(ms)));
        if let Some(tick) = &mut tick {
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            tick.reset();
        }
        let mut pending_renders = HashMap::new();
        let mut route_updates = store.routes.clone();
        // A new process reopens each visible surface without replaying its previous window lifetimes.
        let mut window_revisions: HashMap<_, _> = route_updates
            .borrow()
            .window_revisions
            .iter()
            .filter(|((owner, _), _)| owner == &manifest.id)
            .map(|((_, surface), revision)| (surface.clone(), revision & !1))
            .collect();
        let mut mounted = HashMap::new();
        let mut api_calls = FuturesUnordered::new();
        let mut api_ids = std::collections::HashSet::new();
        let mut last_flush = Instant::now() - MIN_RENDER_INTERVAL;
        let mut flush_deadline: Option<tokio::time::Instant> = None;
        let mut shutdown_requested = false;
        let exit_reason = 'process: {
            if let Err(error) = write_ndjson(&mut stdin, &hello).await {
                break 'process error.to_string();
            }
            route_updates.mark_changed();
            loop {
                tokio::select! {
                _ = &mut shutdown => {
                    shutdown_requested = true;
                    let _ = write_ndjson(&mut stdin, &HostToPlugin::Shutdown).await;
                    break 'process String::new();
                }
                read = stderr.read(&mut stderr_buf), if stderr_open => {
                    match read {
                        Ok(read) if read > 0 => {
                            append_stderr(&mut stderr_tail, &stderr_buf[..read]);
                            stderr_flush.get_or_insert_with(|| tokio::time::Instant::now() + Duration::from_millis(250));
                        }
                        _ => stderr_open = false,
                    }
                }
                _ = async {
                    if let Some(deadline) = stderr_flush {
                        tokio::time::sleep_until(deadline).await;
                    }
                }, if stderr_flush.is_some() => {
                    stderr_flush = None;
                    let text = String::from_utf8_lossy(stderr_tail.make_contiguous()).into_owned();
                    update_plugin(&store, &manifest.id, |state| {
                        if state.stderr_tail == text {
                            return false;
                        }
                        state.stderr_tail = text;
                        true
                    });
                }
                changed = route_updates.changed() => {
                    if changed.is_err() {
                        break 'process "Rex API routes closed".into();
                    }
                    let routes = route_updates.borrow_and_update().clone();
                    let changes = sync_mounts(&store, &manifest, &routes, &mut mounted, &mut pending_renders);
                    for message in changes.into_iter().chain(window_events(&manifest.id, &routes, &mut window_revisions)) {
                        if let Err(error) = write_ndjson(&mut stdin, &message).await {
                            break 'process error.to_string();
                        }
                    }
                }
                Some((id, message)) = api_calls.next(), if !api_calls.is_empty() => {
                    api_ids.remove(&id);
                    if let Err(error) = write_ndjson(&mut stdin, &message).await {
                        break 'process error.to_string();
                    }
                }
                changed = workspace.changed() => {
                    if changed.is_err() {
                        break 'process "workspace event stream closed".into();
                    }
                    let next = workspace.borrow_and_update().clone();
                    for (kind, data) in &next {
                        if manifest.subscriptions.wants(*kind) && current.get(kind) != Some(data) {
                            let message = HostToPlugin::Event { kind: kind.as_str().into(), data: data.clone() };
                            if let Err(error) = write_ndjson(&mut stdin, &message).await {
                                break 'process error.to_string();
                            }
                        }
                    }
                    current = next;
                }
                Ok(()) = config.changed() => {
                    let data = config.borrow_and_update().clone();
                    let message = HostToPlugin::Event { kind: "config_changed".into(), data };
                    if let Err(error) = write_ndjson(&mut stdin, &message).await {
                        break 'process error.to_string();
                    }
                }
                _ = async {
                    if let Some(deadline) = flush_deadline {
                        tokio::time::sleep_until(deadline).await;
                    }
                }, if flush_deadline.is_some() => {
                    flush_renders(&store, &manifest.id, &mut pending_renders);
                    last_flush = Instant::now();
                    flush_deadline = None;
                }
                _ = async {
                    if let Some(interval) = tick.as_mut() {
                        interval.tick().await;
                    }
                }, if tick.is_some() => {
                    let event = HostToPlugin::Event {
                        kind: "tick".into(),
                        data: json!({"elapsed_ms": started.elapsed().as_millis() as u64}),
                    };
                    if let Err(error) = write_ndjson(&mut stdin, &event).await {
                        break 'process error.to_string();
                    }
                }
                msg = inbox.recv() => match msg {
                    Some(PluginInput::UiEvent(message)) => {
                        if let HostToPlugin::UiEvent { target: Some(target), surface_id, .. } = &message
                            && !mounted.get(target).is_some_and(|mount| mount.surface == *surface_id)
                        {
                            continue;
                        }
                        if let Err(error) = write_ndjson(&mut stdin, &message).await {
                            break 'process error.to_string();
                        }
                    }
                    Some(PluginInput::BlockEvents { socket, events }) => {
                        for event in events {
                            let target = BlockTarget { session_id: event.session, block_id: event.block };
                            let current = route_updates.borrow().blocks.get(&target).is_some_and(|mount| {
                                mount.plugin == manifest.id && matches_event(mount, &socket, &event.creator)
                            });
                            if current && mounted.get(&target).is_some_and(|mount| matches_event(mount, &socket, &event.creator)) {
                                let message = HostToPlugin::BlockEvent {
                                    session_id: target.session_id,
                                    block_id: target.block_id,
                                    kind: "server_event".into(),
                                    data: json!({"creator": event.creator, "name": event.name, "payload": event.payload}),
                                };
                                if let Err(error) = write_ndjson(&mut stdin, &message).await {
                                    break 'process error.to_string();
                                }
                            }
                        }
                    }
                    None => break 'process "plugin inbox closed".into(),
                },
                read = read_bounded_line(&mut lines, &mut raw_line) => match read {
                    Ok(0) => break 'process "plugin exited".into(),
                    Ok(_) => {
                        let line = String::from_utf8_lossy(&raw_line);
                        let parsed = (!line.trim().is_empty()).then(|| parse_message(line.trim()));
                        raw_line.clear();
                        let Some(parsed) = parsed else {
                            continue;
                        };
                        match parsed {
                            Ok(PluginToHost::Render { surface_id, tree, target }) => {
                                if accepts_render(&manifest, &mounted, &surface_id, target.0.as_ref()) {
                                    pending_renders.insert((surface_id, target.0), tree);
                                    if last_flush.elapsed() >= MIN_RENDER_INTERVAL {
                                        flush_renders(&store, &manifest.id, &mut pending_renders);
                                        last_flush = Instant::now();
                                        flush_deadline = None;
                                    } else if flush_deadline.is_none() {
                                        let wait = MIN_RENDER_INTERVAL.saturating_sub(last_flush.elapsed());
                                        flush_deadline = Some(tokio::time::Instant::now() + wait);
                                    }
                                }
                            }
                            Ok(PluginToHost::Clear { surface_id, target }) => {
                                let target = target.0;
                                if !accepts_render(&manifest, &mounted, &surface_id, target.as_ref()) {
                                    continue;
                                }
                                pending_renders.remove(&(surface_id.clone(), target.clone()));
                                update_plugin(&store, &manifest.id, |state| {
                                    if let Some(target) = target {
                                        state.block_surfaces.remove(&target).is_some()
                                    } else {
                                        state.surfaces.remove(&surface_id).is_some()
                                    }
                                });
                            }
                            Ok(PluginToHost::RexApi(request)) => {
                                let refusal = if api_ids.contains(&request.request_id) {
                                    Some("Rex API request_id is already in flight")
                                } else if api_calls.len() >= MAX_API_CALLS {
                                    Some("Too many Rex API requests in progress")
                                } else {
                                    None
                                };
                                if let Some(reason) = refusal {
                                    let reply = api::reply(request, Err(anyhow::anyhow!(reason)));
                                    if let Err(error) = write_ndjson(&mut stdin, &reply).await {
                                        break 'process error.to_string();
                                    }
                                    continue;
                                }
                                let id = request.request_id.clone();
                                api_ids.insert(id.clone());
                                let call = api::call(request, &manifest, &route_updates.borrow());
                                api_calls.push(async move { (id, call.await) });
                            }
                            Ok(PluginToHost::RexAction { action, args }) => {
                                if manifest.permissions.allows_action(&action) {
                                    let _ = store.effects.try_send(HostEffect::RexAction {
                                        plugin_id: manifest.id.clone(),
                                        action,
                                        args,
                                    });
                                }
                            }
                            Ok(PluginToHost::SurfaceControl { surface_id, action, title }) => {
                                if manifest.surface(&surface_id).is_some() {
                                    match action {
                                        super::protocol::SurfaceControlAction::SetTitle => {
                                            update_plugin(&store, &manifest.id, |state| {
                                                if state.titles.get(&surface_id) == title.as_ref() {
                                                    return false;
                                                }
                                                if let Some(title) = title {
                                                    state.titles.insert(surface_id, title);
                                                } else {
                                                    state.titles.remove(&surface_id);
                                                }
                                                true
                                            });
                                        }
                                        _ => {
                                            let _ = store.effects.try_send(HostEffect::SurfaceControl {
                                                plugin_id: manifest.id.clone(),
                                                surface_id,
                                                action,
                                            });
                                        }
                                    }
                                }
                            }
                            Ok(PluginToHost::Notify { title, body, .. }) => {
                                if manifest.permissions.allow_notify {
                                    let _ = store.effects.try_send(HostEffect::Notify {
                                        title,
                                        body,
                                    });
                                }
                            }
                            Err(error) => {
                                let message = error.to_string();
                                update_plugin(&store, &manifest.id, |state| {
                                    if state.last_error.as_ref() == Some(&message) { return false }
                                    state.last_error = Some(message);
                                    true
                                });
                            }
                        }
                    }
                    Err(error) => break 'process error.to_string(),
                }
                }
            }
        };

        drop(stdin);
        if shutdown_requested {
            let _ = tokio::time::timeout(Duration::from_millis(40), child.wait()).await;
        }
        if !shutdown_requested && stderr_open {
            let _ = tokio::time::timeout(Duration::from_millis(50), async {
                let mut drained = 0;
                while drained < MAX_STDERR_BYTES {
                    let Ok(read) = stderr.read(&mut stderr_buf).await else {
                        break;
                    };
                    if read == 0 {
                        break;
                    }
                    drained += read;
                    append_stderr(&mut stderr_tail, &stderr_buf[..read]);
                }
            })
            .await;
        }
        let _ = child.kill().await;
        let _ = child.wait().await;

        if shutdown_requested {
            return;
        }

        if started.elapsed() >= Duration::from_secs(30) {
            consecutive_crashes = 1;
            backoff = Duration::from_secs(1);
        } else {
            consecutive_crashes += 1;
        }
        let failed = consecutive_crashes >= MAX_CONSECUTIVE_CRASHES;
        update_plugin(&store, &manifest.id, |state| {
            state.status = if failed {
                PluginStatus::Failed
            } else {
                PluginStatus::BackingOff
            };
            state.restarts = state.restarts.saturating_add(1);
            state.last_error = Some(exit_reason);
            state.stderr_tail = String::from_utf8_lossy(stderr_tail.make_contiguous()).into_owned();
            state.surfaces.clear();
            state.block_surfaces.clear();
            state.titles.clear();
            true
        });
        if failed {
            return;
        }
        tokio::select! {
            _ = &mut shutdown => return,
            _ = tokio::time::sleep(backoff) => {}
        }
        while inbox.try_recv().is_ok() {}
        backoff = (backoff * 2).min(Duration::from_secs(8));
    }
}

fn append_stderr(tail: &mut VecDeque<u8>, bytes: &[u8]) {
    tail.extend(bytes);
    tail.drain(..tail.len().saturating_sub(MAX_STDERR_BYTES));
}

type PendingRenders = HashMap<(String, Option<BlockTarget>), UiNode>;

fn accepts_render(
    manifest: &PluginManifest,
    mounted: &HashMap<BlockTarget, BlockMount>,
    surface: &str,
    target: Option<&BlockTarget>,
) -> bool {
    match target {
        Some(target) => mounted
            .get(target)
            .is_some_and(|mount| mount.surface == surface),
        None => manifest
            .surface(surface)
            .is_some_and(|spec| spec.slot != super::manifest::Slot::BlockRenderer),
    }
}

fn window_events<'a>(
    plugin: &'a str,
    routes: &'a Routes,
    seen: &'a mut HashMap<String, u64>,
) -> impl Iterator<Item = HostToPlugin> + 'a {
    routes
        .window_revisions
        .iter()
        .filter(move |((owner, _), _)| owner == plugin)
        .flat_map(move |((_, surface), &revision)| {
            let previous = seen.get(surface).copied().unwrap_or(0);
            if previous != revision {
                seen.insert(surface.clone(), revision);
            }
            (previous..revision).map(move |n| HostToPlugin::UiEvent {
                surface_id: surface.clone(),
                target: None,
                event: if n.is_multiple_of(2) {
                    "open"
                } else {
                    "window_closed"
                }
                .into(),
                payload: Value::Null,
            })
        })
}

fn sync_mounts(
    store: &SharedStore,
    manifest: &PluginManifest,
    routes: &Routes,
    mounted: &mut HashMap<BlockTarget, BlockMount>,
    pending: &mut PendingRenders,
) -> Vec<HostToPlugin> {
    let next: HashMap<_, _> = routes
        .blocks
        .iter()
        .filter(|(_, mount)| mount.belongs_to(manifest))
        .map(|(target, mount)| (target.clone(), mount.clone()))
        .collect();
    let same_renderer = |left: &BlockMount, right: &BlockMount| {
        left.surface == right.surface && left.endpoint.socket == right.endpoint.socket
    };
    let mut lost = Vec::new();
    let mut events = Vec::new();
    for (target, mount) in mounted.iter() {
        if !next
            .get(target)
            .is_some_and(|next| same_renderer(mount, next))
        {
            events.push(mount.event(target, "unmounted"));
            pending.remove(&(mount.surface.clone(), Some(target.clone())));
            lost.push(target);
        }
    }
    if !lost.is_empty() {
        update_plugin(store, &manifest.id, |state| {
            let mut changed = false;
            for target in lost {
                changed |= state.block_surfaces.remove(target).is_some();
            }
            changed
        });
    }
    for (target, mount) in &next {
        if !mounted
            .get(target)
            .is_some_and(|prev| same_renderer(prev, mount))
        {
            events.push(mount.event(target, "mounted"));
        }
    }
    *mounted = next;
    events
}

fn flush_renders(store: &SharedStore, plugin_id: &str, pending: &mut PendingRenders) {
    if pending.is_empty() {
        return;
    }
    update_plugin(store, plugin_id, |state| {
        let mut changed = false;
        for ((id, target), tree) in pending.drain() {
            changed |= if let Some(target) = target {
                if state
                    .block_surfaces
                    .get(&target)
                    .is_some_and(|previous| previous.surface == id && *previous.tree == tree)
                {
                    false
                } else {
                    state.block_surfaces.insert(
                        target,
                        RenderedBlock {
                            surface: id,
                            tree: Arc::new(tree),
                        },
                    );
                    true
                }
            } else {
                update_tree(&mut state.surfaces, id, tree)
            };
        }
        changed
    });
}

fn update_tree<K: Eq + std::hash::Hash>(
    trees: &mut HashMap<K, Arc<UiNode>>,
    id: K,
    tree: UiNode,
) -> bool {
    if trees.get(&id).is_some_and(|old| **old == tree) {
        return false;
    }
    trees.insert(id, Arc::new(tree));
    true
}

fn update_plugin(
    store: &SharedStore,
    plugin_id: &str,
    f: impl FnOnce(&mut PluginRuntimeState) -> bool,
) {
    store.mutate(|snapshot| {
        snapshot
            .plugins
            .iter_mut()
            .find(|plugin| plugin.manifest.id == plugin_id)
            .is_some_and(f)
    });
}

async fn write_ndjson(
    stdin: &mut tokio::process::ChildStdin,
    message: &HostToPlugin,
) -> std::io::Result<()> {
    let mut encoded = serde_json::to_vec(message)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    if matches!(message, HostToPlugin::BlockEvent { kind, .. } if kind == "server_event")
        && encoded.len() >= MAX_MESSAGE_BYTES
    {
        return Ok(());
    }
    encoded.push(b'\n');
    tokio::time::timeout(PIPE_WRITE_TIMEOUT, stdin.write_all(&encoded)).await?
}

async fn read_bounded_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    out: &mut Vec<u8>,
) -> std::io::Result<usize> {
    let mut total = out.len();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(total);
        }
        if let Some(pos) = memchr::memchr(b'\n', available) {
            let take = pos + 1;
            if total + take > MAX_MESSAGE_BYTES {
                reader.consume(take);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("plugin line exceeds {MAX_MESSAGE_BYTES} bytes"),
                ));
            }
            out.extend_from_slice(&available[..take]);
            reader.consume(take);
            return Ok(total + take);
        }
        let len = available.len();
        if total + len > MAX_MESSAGE_BYTES {
            reader.consume(len);
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("plugin line exceeds {MAX_MESSAGE_BYTES} bytes"),
            ));
        }
        out.extend_from_slice(available);
        reader.consume(len);
        total += len;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::manifest::{Permissions, Slot, Subscriptions, SurfaceSpec};

    #[test]
    fn window_events_preserve_coalesced_closes_and_reopens() {
        let mut routes = Routes::default();
        let surface = ("code".to_owned(), "explorer".to_owned());
        routes
            .window_revisions
            .insert(("other".into(), "inspector".into()), 1);
        routes.window_revisions.insert(surface.clone(), 1);
        let mut seen = HashMap::new();
        let mut events = |routes: &Routes| -> Vec<String> {
            window_events("code", routes, &mut seen)
                .filter_map(|message| match message {
                    HostToPlugin::UiEvent {
                        surface_id, event, ..
                    } if surface_id == "explorer" => Some(event),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(events(&routes), ["open"]);
        routes.window_revisions.insert(surface, 4);
        assert_eq!(events(&routes), ["window_closed", "open", "window_closed"]);
        assert!(events(&routes).is_empty());
    }

    #[test]
    fn mount_events_follow_visibility_without_repeating_on_focus_changes() {
        let (changed, _) = async_channel::bounded(1);
        let (effects, _) = async_channel::bounded(1);
        let (_, route_updates) = watch::channel(Routes::default());
        let store = SharedStore {
            snapshot: Arc::new(RwLock::new(Arc::new(PluginSnapshot::default()))),
            effects,
            changed,
            routes: route_updates,
        };
        let target = BlockTarget {
            session_id: "test session".into(),
            block_id: "test block".into(),
        };
        let endpoint = api::Endpoint {
            socket: "/tmp/test.sock".into(),
            read_only: false,
            session_id: None,
        };
        let mount = BlockMount {
            plugin: "counter".into(),
            surface: "view".into(),
            creator: "org.example.counter".into(),
            label: "Count".into(),
            endpoint: endpoint.clone(),
        };
        assert!(matches_event(
            &mount,
            &endpoint.socket,
            "org.example.counter"
        ));
        assert!(!matches_event(
            &mount,
            Path::new("/tmp/other.sock"),
            "org.example.counter"
        ));
        assert!(!matches_event(
            &mount,
            &endpoint.socket,
            "org.example.other"
        ));
        let mut routes = Routes::default();
        routes.blocks.insert(target.clone(), mount);
        let mut manifest: PluginManifest = serde_json::from_value(json!({
            "id": "counter", "name": "Counter", "command": ["/bin/true"],
            "surfaces": [{"id": "view", "slot": "block_renderer", "creator": "org.example.counter"}]
        }))
        .unwrap();
        let mut pending = PendingRenders::new();
        let mut mounted = HashMap::new();
        let events = sync_mounts(&store, &manifest, &routes, &mut mounted, &mut pending);
        assert!(
            matches!(&events[..], [HostToPlugin::BlockEvent { kind, .. }] if kind == "mounted")
        );
        routes.active = Some(endpoint);
        assert!(sync_mounts(&store, &manifest, &routes, &mut mounted, &mut pending).is_empty());
        pending.insert(("view".into(), Some(target)), UiNode::Spacer);
        manifest.surfaces.clear();
        let events = sync_mounts(&store, &manifest, &routes, &mut mounted, &mut pending);
        assert!(
            matches!(&events[..], [HostToPlugin::BlockEvent { kind, .. }] if kind == "unmounted")
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn bounded_read_retains_partial_message_between_polls() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let (mut writer, reader) = tokio::io::duplex(32);
            let mut reader = BufReader::new(reader);
            let mut line = Vec::new();
            writer.write_all(b"{\"type\":").await.unwrap();
            assert!(
                tokio::time::timeout(
                    Duration::from_millis(20),
                    read_bounded_line(&mut reader, &mut line)
                )
                .await
                .is_err()
            );
            writer.write_all(b"\"clear\"}\n").await.unwrap();
            read_bounded_line(&mut reader, &mut line).await.unwrap();
            assert_eq!(line, b"{\"type\":\"clear\"}\n");
        });
    }

    #[test]
    fn supervisor_runs_plugin_enforces_permissions_and_shuts_down() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("plugin.py");
            std::fs::write(
                &script,
                r#"
import json, sys
for line in sys.stdin:
    msg = json.loads(line)
    if msg.get("type") == "shutdown":
        break
    if msg.get("type") == "hello":
        assert msg["state"] == {"focus": {"host": "test-host"}}, msg["state"]
        print(json.dumps({"type":"surface_control","surface_id":"pill","action":"set_title","title":"Ready"}), flush=True)
        print(json.dumps({"type":"render","surface_id":"pill","tree":{"type":"pill","text":"ready","tone":"ok"}}), flush=True)
        print(json.dumps({"type":"rex_action","action":"server.stop","args":{}}), flush=True)
        print(json.dumps({"type":"rex_action","action":"client.tab.goto","args":{"index":2}}), flush=True)
"#,
            )
            .unwrap();
            let manifest = PluginManifest {
                api_version: API_VERSION,
                id: "test-pill".into(),
                name: "Test Pill".into(),
                version: "0.1.0".into(),
                enabled: true,
                command: vec!["python3".into(), "plugin.py".into()],
                permissions: Permissions {
                    rex_actions: vec!["client.tab.goto".into()],
                    rex_api: Vec::new(),
                    allow_windows: false,
                    allow_notify: false,
                },
                subscriptions: Subscriptions {
                    events: vec![SubscriptionKind::Focus],
                    interval_ms: None,
                },
                settings: Vec::new(),
                surfaces: vec![SurfaceSpec {
                    id: "pill".into(),
                    slot: Slot::BottomBar,
                    zone: Default::default(),
                    priority: 0,
                    title: None,
                    icon: None,
                    anchor: None,
                    width: None,
                    default_size: None,
                    creator: None,
                    match_program: None,
                    match_label: None,
                    match_cwd: None,
                    match_focused: false,
                }],
                root: dir.path().to_path_buf(),
            };
            let (changed_tx, changed_rx) = async_channel::bounded(4);
            let (effects_tx, effects_rx) = async_channel::bounded(8);
            let (_routes, route_updates) = watch::channel(Routes::default());
            let store = SharedStore {
                snapshot: Arc::new(RwLock::new(Arc::new(PluginSnapshot {
                    bars: BarsConfig::default(),
                    plugins: vec![PluginRuntimeState {
                        manifest: manifest.clone(),
                        config: json!({}),
                        config_error: None,
                        status: PluginStatus::Starting,
                        restarts: 0,
                        last_error: None,
                        stderr_tail: String::new(),
                        surfaces: HashMap::new(),
                        titles: HashMap::new(),
                block_surfaces: HashMap::new(),
                    }],
                    ..Default::default()
                }))),
                effects: effects_tx,
                changed: changed_tx,
                routes: route_updates,
            };
            let (_tx, rx) = mpsc::channel(4);
            let (_events, workspace) = watch::channel(WorkspaceEvents::from([
                (SubscriptionKind::Focus, json!({"host": "test-host"})),
                (SubscriptionKind::Workspace, json!({"tabs": []})),
            ]));
            let (shutdown, quit) = oneshot::channel();
            let (_config, config_updates) = watch::channel(json!({}));
            let task = tokio::spawn(supervise_plugin(manifest, store.clone(), rx, workspace, config_updates, quit));
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                let snap = store.snapshot();
                if snap.plugins[0].surfaces.contains_key("pill") {
                    break;
                }
                let _ = tokio::time::timeout(Duration::from_millis(200), changed_rx.recv()).await;
            }
            let snap = store.snapshot();
            assert!(snap.plugins[0].surfaces.contains_key("pill"));
            assert_eq!(snap.plugins[0].titles["pill"], "Ready");
            let effect = tokio::time::timeout(Duration::from_secs(2), effects_rx.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(effect, HostEffect::RexAction { action, .. } if action == "client.tab.goto")
            );
            assert!(effects_rx.try_recv().is_err());
            let _ = shutdown.send(());
            tokio::time::timeout(Duration::from_secs(2), task)
                .await
                .unwrap()
                .unwrap();
        });
    }
}
