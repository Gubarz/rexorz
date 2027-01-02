//! Native launcher activation, status item, window visibility and desktop permissions.
use crate::{
    config::preferences::Preferences,
    workspace::workspace_ui::{WindowRole, WorkspaceUi},
};
use gpui::{AnyWindowHandle, App, Context, Global, Window, prelude::*};
use rex_config::options::desktop::{ICON_SELECTION, ICON_VISIBILITY, SHOW_WINDOW};
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
};
mod activation;
mod artwork;
mod bus;
mod permissions;
mod shortcut;
mod sway;

#[derive(Clone)]
pub(crate) enum Request {
    Activate,
    Toggle,
    Open(Vec<crate::launch_target::Target>),
    QuickTerminal,
}
pub(crate) struct Launch {
    service: Option<bus::Service>,
    listener: Option<activation::Listener>,
    connect_bus: bool,
}
struct Presence {
    service: Option<bus::Service>,
    socket: PathBuf,
    hidden: bool,
    sway_placements: Vec<sway::Placement>,
    hidden_windows: Vec<AnyWindowHandle>,
    last: Option<AnyWindowHandle>,
    pixels: Option<std::sync::Arc<Vec<u32>>>,
    tray_artwork: Option<(artwork::Icon, Arc<Vec<u8>>)>,
    artwork_loading: bool,
    gnome_icon_refresh: Option<gpui::Task<()>>,
    unix_primary: bool,
    awaiting_takeover: bool,
    shortcut: Option<async_channel::Sender<()>>,
    autostart: bool,
    tray_active: bool,
}
impl Global for Presence {}

impl Launch {
    pub(crate) fn connect(explicit: bool, toggle: bool, quick_terminal: bool) -> Option<Self> {
        let (message, method) = if quick_terminal {
            (2, "ToggleQuickTerminal")
        } else if toggle {
            (1, "Toggle")
        } else {
            (0, "Activate")
        };
        match activation::Activation::connect(message, !explicit) {
            Ok(activation::Activation::Forwarded) => None,
            Ok(activation::Activation::Primary(listener)) => Some(Self {
                service: None,
                listener: Some(listener),
                connect_bus: true,
            }),
            _ if explicit => Some(Self {
                service: None,
                listener: None,
                connect_bus: true,
            }),
            _ => match bus::connect(false, method) {
                bus::Launch::Forwarded => None,
                bus::Launch::Local(service) => Some(Self {
                    service,
                    listener: None,
                    connect_bus: false,
                }),
            },
        }
    }

    pub(crate) fn prepare(socket: PathBuf, autostart: bool, awaiting_takeover: bool, cx: &mut App) {
        cx.set_quit_on_last_window_close(false);
        cx.set_global(Presence {
            service: None,
            socket,
            hidden: false,
            sway_placements: Vec::new(),
            hidden_windows: Vec::new(),
            last: None,
            pixels: None,
            tray_artwork: None,
            artwork_loading: false,
            gnome_icon_refresh: None,
            unix_primary: false,
            shortcut: None,
            awaiting_takeover,
            autostart,
            tray_active: false,
        });
        cx.observe_global::<Preferences>(|cx| cx.defer(refresh))
            .detach();
        cx.on_window_closed(|cx| cx.defer(refresh)).detach();
        cx.defer(refresh);
    }

    pub(crate) fn start(self, cx: &mut App) -> bool {
        let activation =
            self.listener
                .and_then(|listener| match crate::platform::runtime::shared() {
                    Ok(runtime) => Some((listener, runtime)),
                    Err(error) => {
                        eprintln!("rexorz activation: {error:#}");
                        None
                    }
                });
        let presence = cx.global_mut::<Presence>();
        presence.awaiting_takeover = false;
        presence.unix_primary = activation.is_some();
        let can_activate =
            presence.unix_primary || self.service.as_ref().is_some_and(|s| s.primary);
        if let Some((listener, runtime)) = activation {
            let (tx, rx) = async_channel::bounded(32);
            runtime.spawn(async move {
                if let Err(error) = listener.serve(&tx).await {
                    eprintln!("rexorz activation: {error:#}");
                }
            });
            watch_requests(rx, cx);
        }
        if let Some(service) = self.service {
            attach_service(service, cx);
        }
        cx.defer(move |cx| {
            if self.connect_bus {
                let service = cx
                    .background_executor()
                    .spawn(async { bus::connect(true, "Activate") });
                cx.spawn(async move |cx| {
                    if let bus::Launch::Local(Some(service)) = service.await {
                        let _ = cx.update(|cx| attach_service(service, cx));
                    }
                })
                .detach();
            }
        });
        can_activate
    }

    pub(crate) fn take_over(cx: &mut App) {
        let Some(launch) = Self::connect(true, false, false) else {
            return;
        };
        if !launch.start(cx) && cx.windows().is_empty() {
            activate(Request::Activate, cx);
        }
    }
}

fn attach_service(service: bus::Service, cx: &mut App) {
    watch_requests(service.events.clone(), cx);
    let presence = cx.global_mut::<Presence>();
    let _ = service
        .updates
        .try_send(bus::Update::Visibility(presence.tray_active));
    if let Some((icon, pixels)) = &presence.tray_artwork {
        let _ = service
            .updates
            .try_send(bus::Update::Icon(*icon, pixels.clone()));
    }
    presence.service = Some(service);
    cx.defer(refresh);
}

fn watch_requests(requests: async_channel::Receiver<Request>, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Ok(request) = requests.recv().await {
            if cx.update(|cx| activate(request, cx)).is_err() {
                break;
            }
        }
    })
    .detach();
}

fn refresh(cx: &mut App) {
    let prefs = cx.global::<Preferences>();
    let mode = prefs.text(ICON_VISIBILITY);
    let active = mode == "dockAndMenuBar" || (mode == "menuBarOnly" && cx.windows().is_empty());
    let presence = cx.global_mut::<Presence>();
    if presence.tray_active != active {
        presence.tray_active = active;
        if let Some(service) = &presence.service {
            let _ = service.updates.try_send(bus::Update::Visibility(active));
        }
    }
    shortcut::refresh(cx);
    refresh_artwork(cx);
}

fn refresh_artwork(cx: &mut App) {
    let icon = artwork::Icon::from_preference(cx.global::<Preferences>().text(ICON_SELECTION));
    let presence = cx.global_mut::<Presence>();
    if presence.artwork_loading
        || presence
            .tray_artwork
            .as_ref()
            .is_some_and(|(current, _)| *current == icon)
    {
        return;
    }
    presence.artwork_loading = true;
    presence.gnome_icon_refresh = None;
    let prepared = cx.background_executor().spawn(async move {
        artwork::prepare_previews();
        let launcher_ready = icon
            .install()
            .inspect_err(|error| {
                eprintln!("rexorz artwork: {error:#}");
            })
            .is_ok();
        let window = Arc::new(icon.pixmap(128));
        let tray = Arc::new(
            icon.pixmap(48)
                .into_iter()
                .flat_map(u32::to_be_bytes)
                .collect::<Vec<_>>(),
        );
        (window, tray, launcher_ready)
    });
    cx.spawn(async move |cx| {
        let (pixels, tray, launcher_ready) = prepared.await;
        let _ = cx.update(|cx| {
            let live =
                artwork::Icon::from_preference(cx.global::<Preferences>().text(ICON_SELECTION))
                    == icon;
            let presence = cx.global_mut::<Presence>();
            presence.artwork_loading = false;
            if live {
                let changed = presence.pixels.is_some();
                presence.pixels = Some(pixels);
                presence.tray_artwork = Some((icon, tray.clone()));
                if let Some(service) = &presence.service {
                    let _ = service.updates.try_send(bus::Update::Icon(icon, tray));
                }
                for handle in cx.windows() {
                    let _ = handle.update(cx, |_, window, cx| {
                        window_opened(window, cx);
                        window.refresh();
                    });
                }
                if changed && launcher_ready {
                    queue_gnome_icon_refresh(cx);
                }
            } else {
                presence.tray_artwork = None;
                refresh_artwork(cx);
            }
        });
    })
    .detach();
}

fn queue_gnome_icon_refresh(cx: &mut App) {
    if !artwork::gnome_wayland() {
        return;
    }
    // GNOME debounces launcher changes for five seconds and can keep an old icon
    // on existing windows even after it reloads the launcher.
    let delay = cx
        .background_executor()
        .timer(std::time::Duration::from_secs(7));
    let task = cx.spawn(async move |cx| {
        delay.await;
        let _ = cx.update(|cx| {
            for handle in cx.windows() {
                let _ = handle.update(cx, |_, window, _| artwork::refresh_gnome_window(window));
            }
        });
    });
    cx.global_mut::<Presence>().gnome_icon_refresh = Some(task);
}

pub(crate) fn window_opened(window: &mut Window, cx: &mut App) {
    if let Some(pixels) = cx.try_global::<Presence>().and_then(|p| p.pixels.clone()) {
        window.set_app_id(artwork::APP_ID);
        if let Some(xid) = artwork::xid(window) {
            cx.background_executor()
                .spawn(async move {
                    artwork::apply(xid, &pixels);
                })
                .detach();
        }
    }
    cx.defer(refresh);
}

pub(crate) fn icon_preview(value: &str) -> Option<Arc<gpui::RenderImage>> {
    artwork::preview(artwork::Icon::from_preference(value))
}

pub(crate) fn keep_alive(cx: &App) -> bool {
    if crate::quick_terminal::is_opening(cx) {
        return true;
    }
    let prefs = cx.global::<Preferences>();
    cx.try_global::<Presence>().is_some_and(|p| {
        let primary = p.unix_primary || p.service.as_ref().is_some_and(|s| s.primary);
        let registered = p
            .service
            .as_ref()
            .is_some_and(|s| s.registered.load(Ordering::Relaxed));
        p.awaiting_takeover
            || p.shortcut.as_ref().is_some_and(|stop| !stop.is_closed())
            || (prefs.text(ICON_VISIBILITY) != "dockOnly" && registered)
            || (primary && !prefs.flag(SHOW_WINDOW))
    })
}

pub(crate) fn forward_targets(targets: &[crate::launch_target::Target]) -> anyhow::Result<bool> {
    use std::os::unix::net::UnixDatagram;
    let Some(dir) = activation::runtime_directory()? else {
        return Ok(false);
    };
    let socket = dir.join("rexorz-activate.sock");
    let data = serde_json::to_vec(targets)?;
    anyhow::ensure!(
        data.len() < 65536,
        "Too many folders or links in one request"
    );
    match UnixDatagram::unbound()?.send_to(&data, socket) {
        Ok(_) => Ok(true),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

fn activate(request: Request, cx: &mut App) {
    if let Request::Open(targets) = request {
        let existing = cx
            .active_window()
            .into_iter()
            .chain(cx.windows())
            .filter(|handle| !crate::quick_terminal::is_window(*handle, cx))
            .find_map(|h| h.downcast::<WorkspaceUi>());
        let handle = if let Some(handle) = existing {
            Ok(handle)
        } else {
            crate::workspace_window(
                cx.global::<Presence>().socket.clone(),
                None,
                false,
                WindowRole::Workspace,
                cx,
            )
        };
        if let Err(error) = handle.and_then(|h| {
            h.update(cx, |ui, window, cx| {
                window.activate_window();
                cx.activate(true);
                ui.open_targets(targets, window, cx);
            })
        }) {
            eprintln!("rexorz: {error:#}");
        }
        return;
    }
    if matches!(request, Request::QuickTerminal) {
        crate::quick_terminal::toggle(cx);
        return;
    }
    if sway::switch(
        matches!(request, Request::Toggle),
        &mut cx.global_mut::<Presence>().sway_placements,
    ) {
        return;
    }
    let windows: Vec<_> = cx
        .windows()
        .into_iter()
        .filter(|window| !crate::quick_terminal::is_window(*window, cx))
        .collect();
    let active = cx.active_window().filter(|window| windows.contains(window));
    let presence = cx.global_mut::<Presence>();
    if matches!(request, Request::Toggle) && !presence.hidden && active.is_some() {
        presence.last = active;
        presence.hidden = true;
        presence.hidden_windows = windows.clone();
        for h in windows {
            let _ = h.update(cx, |_, w, _| w.minimize_window());
        }
        return;
    }
    presence.hidden = false;
    let last = presence.last;
    let socket = presence.socket.clone();
    let autostart = presence.autostart;
    let restore = std::mem::take(&mut presence.hidden_windows);
    for handle in restore {
        if Some(handle) != last && windows.contains(&handle) {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        }
    }
    if let Some(handle) = last
        .filter(|h| windows.contains(h))
        .or(active)
        .or_else(|| windows.first().copied())
    {
        let _ = handle.update(cx, |_, window, cx| {
            window.activate_window();
            cx.activate(true);
        });
    } else {
        let work = crate::WorkspaceWorker::start(
            socket.clone(),
            None,
            false,
            crate::WorkspaceLaunch {
                preset: cx.global::<Preferences>().client.keybind_preset,
                autostart,
                remote: cx
                    .global::<crate::workspace::hosts::RemoteHosts>()
                    .lease(&socket)
                    .is_some(),
                pinned_tab: None,
                restore_session: None,
            },
        );
        if let Err(error) =
            crate::open_started_workspace(socket, false, WindowRole::Workspace, work, None, cx)
        {
            eprintln!("rexorz: {error:#}");
        }
    }
}

impl WorkspaceUi {
    pub(crate) fn perform_presence_action(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match action {
            "client.visibility.toggle" => cx.defer(|cx| activate(Request::Toggle, cx)),
            "client.permissions" => permissions::show(window, cx),
            _ => return false,
        }
        true
    }
}
