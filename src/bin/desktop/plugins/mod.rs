pub(crate) mod api;
pub(crate) mod builtin_bars;
mod cli;
pub(crate) mod config;
mod controls;
mod graph;
mod images;
pub(crate) mod manifest;
pub(crate) mod protocol;
pub(crate) mod render;
mod source;
pub(crate) mod supervisor;
mod workbench;

use api::{BlockMount, Endpoint, Routes};
pub(super) use cli::{PluginArgs, run as run_cli};
use gpui::{AnyWindowHandle, App, BorrowAppContext, Global, WindowHandle};
use manifest::Slot;
use protocol::{BlockTarget, SurfaceControlAction, UiNode};
use render::PluginWindow;
use serde_json::Value;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
};
use supervisor::{
    HostEffect, PluginSnapshot, SupervisorCommand, SupervisorHandle, WorkspaceEvents,
};

#[derive(Clone)]
pub(crate) struct SidebarSurface {
    pub(crate) plugin_id: String,
    pub(crate) surface_id: String,
    pub(crate) title: String,
    pub(crate) icon: String,
    pub(crate) tree: Option<Arc<UiNode>>,
    pub(crate) last_error: Option<String>,
}

pub(crate) struct BlockSurface {
    pub(crate) plugin_id: String,
    pub(crate) surface_id: String,
    pub(crate) tree: Option<Arc<UiNode>>,
    pub(crate) last_error: Option<String>,
}

pub(crate) struct PluginsChanged;
impl Global for PluginsChanged {}

#[derive(PartialEq, Eq)]
struct WindowRoutes {
    endpoint: Option<Endpoint>,
    blocks: HashMap<BlockTarget, BlockMount>,
}

pub(crate) struct Plugins {
    store: supervisor::SharedStore,
    commands: tokio::sync::mpsc::Sender<SupervisorCommand>,
    workspace: tokio::sync::watch::Sender<WorkspaceEvents>,
    workspace_window: Cell<Option<AnyWindowHandle>>,
    routes: tokio::sync::watch::Sender<Routes>,
    window_routes: RefCell<HashMap<AnyWindowHandle, WindowRoutes>>,
    images: RefCell<images::ImageBank>,
    windows: RefCell<HashMap<(String, String), WindowHandle<PluginWindow>>>,
}

impl Global for Plugins {}

impl Plugins {
    pub(crate) fn start(cx: &mut App) {
        let handle = SupervisorHandle::start(cx);
        let changed = handle.changed;
        let effects = handle.effects;
        cx.set_global(PluginsChanged);
        cx.set_global(Self {
            store: handle.store,
            commands: handle.commands,
            windows: RefCell::new(HashMap::new()),
            workspace: handle.workspace,
            workspace_window: Cell::new(None),
            routes: handle.routes,
            window_routes: RefCell::default(),
            images: RefCell::default(),
        });
        let mut shutdown = Some(handle.shutdown);
        let mut stopped = Some(handle.stopped);
        cx.on_app_quit(move |_| {
            if let Some(quit) = shutdown.take() {
                let _ = quit.send(());
            }
            let stopped = stopped.take();
            async move {
                if let Some(stopped) = stopped {
                    let _ = stopped.await;
                }
            }
        })
        .detach();
        cx.on_window_closed(|cx| {
            let plugins = cx.global::<Self>();
            let windows = cx.windows();
            plugins
                .windows
                .borrow_mut()
                .retain(|(plugin, surface), handle| {
                    let open = windows.contains(&(*handle).into());
                    if !open {
                        plugins.record_window_transition(plugin, surface);
                    }
                    open
                });
            plugins
                .window_routes
                .borrow_mut()
                .retain(|handle, _| windows.contains(handle));
            if plugins
                .workspace_window
                .get()
                .is_some_and(|handle| !windows.contains(&handle))
            {
                let fallback = plugins
                    .window_routes
                    .borrow()
                    .iter()
                    .min_by_key(|(handle, route)| {
                        (
                            route
                                .endpoint
                                .as_ref()
                                .map_or(2, |endpoint| u8::from(endpoint.read_only)),
                            handle.window_id().as_u64(),
                        )
                    })
                    .map(|(handle, _)| *handle);
                plugins.workspace_window.set(fallback);
            }
            plugins.publish_routes();
        })
        .detach();
        cx.spawn(async move |cx| {
            while changed.recv().await.is_ok() {
                if cx
                    .update(|cx| {
                        let plugins = cx.global::<Self>();
                        let removed = plugins.images.borrow_mut().refresh(&plugins.snapshot());
                        for image in removed {
                            cx.drop_image(image, None);
                        }
                        cx.update_global::<PluginsChanged, _>(|_, _| ());
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            while let Ok(effect) = effects.recv().await {
                if cx.update(|cx| apply_host_effect(effect, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn snapshot(&self) -> Arc<PluginSnapshot> {
        self.store.snapshot()
    }

    pub(crate) fn update_routes(
        &self,
        handle: AnyWindowHandle,
        active: bool,
        endpoint: Option<Endpoint>,
        blocks: HashMap<BlockTarget, BlockMount>,
    ) {
        let claim = (active || self.workspace_window.get().is_none()) && !self.owns_context(handle);
        if claim {
            self.workspace_window.set(Some(handle));
        }
        let mut routes = self.window_routes.borrow_mut();
        let next = WindowRoutes { endpoint, blocks };
        if routes.get(&handle) != Some(&next) || claim {
            routes.insert(handle, next);
            drop(routes);
            self.publish_routes();
        }
    }

    fn publish_routes(&self) {
        let windows = self.window_routes.borrow();
        let active = self
            .workspace_window
            .get()
            .and_then(|handle| windows.get(&handle))
            .and_then(|route| route.endpoint.as_ref());
        let mut blocks: HashMap<BlockTarget, BlockMount> = HashMap::new();
        let mut ordered: Vec<_> = windows
            .iter()
            .filter(|(_, route)| !route.blocks.is_empty())
            .collect();
        ordered.sort_unstable_by_key(|(handle, _)| {
            (!self.owns_context(**handle), handle.window_id().as_u64())
        });
        for (_, route) in ordered {
            for (target, mount) in &route.blocks {
                let existing = blocks
                    .entry(target.clone())
                    .or_insert_with(|| mount.clone());
                if existing.endpoint.read_only && !mount.endpoint.read_only {
                    existing.clone_from(mount);
                }
            }
        }
        self.routes.send_if_modified(|previous| {
            if previous.active.as_ref() == active && previous.blocks == blocks {
                return false;
            }
            previous.active = active.cloned();
            previous.blocks = blocks;
            true
        });
    }

    pub(crate) fn owns_context(&self, handle: AnyWindowHandle) -> bool {
        self.workspace_window.get() == Some(handle)
    }

    pub(crate) fn publish_workspace(&self, events: WorkspaceEvents) {
        self.workspace.send_if_modified(|current| {
            if *current == events {
                return false;
            }
            *current = events;
            true
        });
    }

    pub(crate) fn workspace(
        cx: &App,
    ) -> Option<WindowHandle<crate::workspace::workspace_ui::WorkspaceUi>> {
        let active = cx.active_window().and_then(|handle| handle.downcast());
        let previous = cx
            .global::<Self>()
            .workspace_window
            .get()
            .and_then(|handle| handle.downcast());
        active.or(previous.filter(|handle| cx.windows().contains(&(*handle).into())))
    }

    pub(crate) fn send_ui_event(
        &self,
        plugin_id: &str,
        surface_id: &str,
        target: Option<BlockTarget>,
        event: String,
        payload: Value,
    ) {
        let _ = self.commands.try_send(SupervisorCommand::UiEvent {
            plugin_id: plugin_id.to_owned(),
            surface_id: surface_id.to_owned(),
            target,
            event,
            payload,
        });
    }

    pub(crate) fn dispatch_block_events(
        &self,
        socket: PathBuf,
        events: Vec<rex_api::workspace::BlockEvent>,
    ) {
        let _ = self
            .commands
            .try_send(SupervisorCommand::ServerBlockEvents { socket, events });
    }

    pub(crate) fn refresh_configs(&self) {
        let _ = self.commands.try_send(SupervisorCommand::RefreshConfigs);
    }

    pub(crate) fn reload(&self) {
        let _ = self.commands.try_send(SupervisorCommand::Reload);
    }

    pub(crate) fn allows_action(&self, plugin_id: &str, action: &str) -> bool {
        self.snapshot()
            .plugins
            .iter()
            .find(|plugin| plugin.manifest.id == plugin_id)
            .is_some_and(|plugin| {
                plugin.manifest.enabled && plugin.manifest.permissions.allows_action(action)
            })
    }

    fn run_workspace_action(plugin_id: &str, action: &str, args: &Value, cx: &mut App) {
        if !cx.global::<Self>().allows_action(plugin_id, action) {
            return;
        }
        if let Some(workspace) = Self::workspace(cx) {
            let _ = workspace.update(cx, |ui, window, cx| ui.act(action, args, window, cx));
        } else if matches!(action, "rexorz.terminal.paste" | "rexorz.source.open_split")
            && let Some(active) = cx.active_window()
        {
            cx.defer(move |cx| {
                let _ = active.update(cx, |_, window, cx| {
                    drop(window.prompt(
                        gpui::PromptLevel::Info,
                        "Focus a terminal pane first",
                        None,
                        &["OK"],
                        cx,
                    ));
                });
            });
        }
    }

    fn record_window_transition(&self, plugin: &str, surface: &str) {
        let snapshot = self.snapshot();
        self.routes.send_modify(|routes| {
            routes.window_revisions.retain(|(owner, id), revision| {
                !revision.is_multiple_of(2)
                    || snapshot.plugins.iter().any(|entry| {
                        &entry.manifest.id == owner
                            && entry
                                .manifest
                                .surface(id)
                                .is_some_and(|s| s.slot == Slot::Window)
                    })
            });
            *routes
                .window_revisions
                .entry((plugin.to_owned(), surface.to_owned()))
                .or_default() += 1;
        });
    }

    pub(crate) fn open_window(plugin_id: &str, surface_id: &str, cx: &mut App) -> bool {
        let key = (plugin_id.to_owned(), surface_id.to_owned());
        let snapshot = cx.global::<Self>().snapshot();
        let Some(plugin) = snapshot.plugins.iter().find(|p| p.manifest.id == plugin_id) else {
            return false;
        };
        if !plugin.manifest.enabled || !plugin.manifest.permissions.allow_windows {
            return false;
        }
        let Some(spec) = plugin.manifest.surface(surface_id) else {
            return false;
        };
        if spec.slot != Slot::Window {
            return false;
        }
        let existing = cx.global::<Self>().windows.borrow().get(&key).copied();
        if let Some(existing) = existing {
            let _ = existing.update(cx, |_, window, _| window.activate_window());
            return true;
        }
        let title = spec.display_title(&plugin.manifest.name).to_owned();
        let size = spec.default_size.unwrap_or([720., 480.]);
        if let Ok(handle) =
            PluginWindow::open(plugin_id.to_owned(), surface_id.to_owned(), title, size, cx)
        {
            let plugins = cx.global::<Self>();
            plugins.windows.borrow_mut().insert(key, handle);
            plugins.record_window_transition(plugin_id, surface_id);
            true
        } else {
            false
        }
    }

    pub(crate) fn close_window(plugin_id: &str, surface_id: &str, cx: &mut App) {
        let key = (plugin_id.to_owned(), surface_id.to_owned());
        let handle = cx.global::<Self>().windows.borrow().get(&key).copied();
        if let Some(handle) = handle {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    pub(crate) fn block_renderer_for(
        &self,
        creator: &str,
        target: &BlockTarget,
    ) -> Option<BlockSurface> {
        let snapshot = self.snapshot();
        let (plugin, spec) = snapshot.block_renderer(creator)?;
        Some(BlockSurface {
            plugin_id: plugin.manifest.id.clone(),
            surface_id: spec.id.clone(),
            tree: plugin
                .block_surfaces
                .get(target)
                .filter(|rendered| rendered.surface == spec.id)
                .map(|rendered| rendered.tree.clone()),
            last_error: plugin.last_error.clone(),
        })
    }

    pub(crate) fn pane_surfaces(
        &self,
        slot: Slot,
        program: Option<&str>,
        label: &str,
        cwd: Option<&str>,
        creator: &str,
        focused: bool,
    ) -> Vec<(String, String, Arc<UiNode>)> {
        let snapshot = self.snapshot();
        let mut out = Vec::new();
        for plugin in snapshot
            .plugins
            .iter()
            .filter(|plugin| plugin.manifest.enabled)
        {
            for spec in &plugin.manifest.surfaces {
                if spec.slot == slot
                    && (!spec.match_focused || focused)
                    && spec.matches_pane(program, label, cwd, creator)
                    && let Some(surface) = plugin.surfaces.get(&spec.id)
                {
                    out.push((plugin.manifest.id.clone(), spec.id.clone(), surface.clone()));
                }
            }
        }
        out
    }

    pub(crate) fn sidebar_surfaces(&self, slot: Slot) -> Vec<SidebarSurface> {
        let snapshot = self.snapshot();
        let mut out = Vec::new();
        for plugin in snapshot
            .plugins
            .iter()
            .filter(|plugin| plugin.manifest.enabled)
        {
            for spec in &plugin.manifest.surfaces {
                if spec.slot == slot {
                    let title = plugin.title(spec).to_owned();
                    let icon = spec
                        .icon
                        .clone()
                        .unwrap_or_else(|| title.chars().next().unwrap_or('P').to_string());
                    let tree = plugin.surfaces.get(&spec.id).cloned();
                    out.push(SidebarSurface {
                        plugin_id: plugin.manifest.id.clone(),
                        surface_id: spec.id.clone(),
                        title,
                        icon,
                        tree,
                        last_error: plugin.last_error.clone(),
                    });
                }
            }
        }
        out
    }

    pub(crate) fn palette_surfaces(&self) -> Vec<(String, String, String, Slot)> {
        let snapshot = self.snapshot();
        let mut out = Vec::new();
        for plugin in snapshot
            .plugins
            .iter()
            .filter(|plugin| plugin.manifest.enabled)
        {
            for spec in &plugin.manifest.surfaces {
                if spec.slot == Slot::Hud
                    || (spec.slot == Slot::Window && plugin.manifest.permissions.allow_windows)
                {
                    let title = plugin.title(spec).to_owned();
                    out.push((
                        plugin.manifest.id.clone(),
                        spec.id.clone(),
                        title,
                        spec.slot,
                    ));
                }
            }
        }
        out
    }
}

fn apply_host_effect(effect: HostEffect, cx: &mut App) {
    match effect {
        HostEffect::RexAction {
            plugin_id,
            action,
            args,
        } => Plugins::run_workspace_action(&plugin_id, &action, &args, cx),
        HostEffect::SurfaceControl {
            plugin_id,
            surface_id,
            action,
        } => match action {
            SurfaceControlAction::Open | SurfaceControlAction::Focus => {
                Plugins::open_window(&plugin_id, &surface_id, cx);
            }
            SurfaceControlAction::Close => {
                Plugins::close_window(&plugin_id, &surface_id, cx);
            }
            SurfaceControlAction::SetTitle => {}
        },
        HostEffect::Notify { title, body } => {
            let notice = if body.is_empty() {
                title
            } else {
                format!("{title}: {body}")
            };
            if let Some(workspace) = Plugins::workspace(cx) {
                let _ = workspace.update(cx, |ui, _, cx| {
                    ui.connection_notice(Some(notice), cx);
                });
            }
        }
    }
}
