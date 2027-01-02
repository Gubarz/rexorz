use crate::{
    Preferences, WorkspaceLaunch, WorkspaceWorker,
    hosts::{self, RemoteHosts},
    workspace_ui::WorkspaceUi,
};
use anyhow::{Context as _, Result};
use gpui::{
    AnyWindowHandle, App, Bounds, Global, Pixels, Window, WindowBounds, WindowKind, WindowOptions,
    point, prelude::*, px, size,
};
use rex_config::options::desktop::{
    QUICK_DISPLAY, QUICK_EDGE, QUICK_HEIGHT, QUICK_HIDE_ON_BLUR, QUICK_HOST, QUICK_WIDTH,
};
use std::path::PathBuf;

struct QuickTerminal {
    local: Option<PathBuf>,
    autostart: bool,
    window: Option<AnyWindowHandle>,
    opening: bool,
}
impl Global for QuickTerminal {}

pub(super) fn init(local: Option<PathBuf>, autostart: bool, cx: &mut App) {
    cx.set_global(QuickTerminal {
        local,
        autostart,
        window: None,
        opening: false,
    });
}

pub(super) fn is_opening(cx: &App) -> bool {
    cx.try_global::<QuickTerminal>()
        .is_some_and(|state| state.opening)
}

pub(super) fn is_window(window: AnyWindowHandle, cx: &App) -> bool {
    cx.try_global::<QuickTerminal>()
        .is_some_and(|state| state.window == Some(window))
}

pub(super) fn toggle(cx: &mut App) {
    let state = cx.global_mut::<QuickTerminal>();
    if let Some(handle) = state.window.take()
        && handle
            .update(cx, |_, window, _| window.remove_window())
            .is_ok()
    {
        return;
    }
    let state = cx.global_mut::<QuickTerminal>();
    if state.opening {
        return;
    }
    state.opening = true;
    let local = state.local.clone();
    let autostart = state.autostart;
    let origin = cx.active_window();
    let prefs = cx.global::<Preferences>().clone();
    let host = prefs.text(QUICK_HOST).trim().to_owned();
    let existing = cx
        .global::<RemoteHosts>()
        .saved_host(&host)
        .and_then(|saved| {
            cx.global::<RemoteHosts>()
                .find_endpoint(&saved.desktop_endpoints().cloned().collect::<Vec<_>>())
        });
    let connected_socket = existing
        .as_ref()
        .map(|lease| lease.tunnel.socket().to_owned());
    let job = cx.background_spawn(async move {
        let remote = !host.is_empty();
        let mut tunnel = None;
        let socket = if let Some(socket) = connected_socket {
            socket
        } else if remote {
            let catalog = rex_client::remote::hosts::saved_hosts()?;
            let saved = catalog
                .hosts
                .into_iter()
                .find(|saved| saved.id == host || saved.label == host)
                .with_context(|| {
                    format!("Quick Terminal host {host:?} is missing from Remote Hosts")
                })?;
            let agent = hosts::ssh_agent(&prefs);
            let mut error = anyhow::anyhow!("No desktop endpoint for {}", saved.label);
            for address in saved.desktop_endpoints() {
                match hosts::connect_workspace_endpoint(address, &agent, |_| {}) {
                    Ok(connected) => {
                        tunnel = Some((address.clone(), connected));
                        break;
                    }
                    Err(failure) => error = failure,
                }
            }
            tunnel
                .as_ref()
                .map(|(_, tunnel)| tunnel.socket().to_owned())
                .ok_or(error)?
        } else {
            local.context("Could not locate the local Rex server")?
        };
        let startup = prefs.startup_command();
        let default = if !remote && startup.is_none() {
            crate::shell_integration::prepare();
            crate::shell_integration::command()
        } else {
            None
        };
        let (session, tab) = crate::runtime::shared()?.block_on(async {
            let creator =
                rex_client::folder_open::connect_session_creator(&socket, autostart && !remote)
                    .await?;
            Ok::<_, anyhow::Error>(
                creator
                    .quick_terminal(startup.as_deref(), default.as_deref())
                    .await?,
            )
        })?;
        Ok::<_, anyhow::Error>((socket, session, tab, tunnel))
    });
    cx.spawn(async move |cx| {
        let result = job.await;
        let _ = cx.update(|cx| {
            let _lease = existing;
            let result = result.and_then(|(socket, session, tab, tunnel)| {
                let _lease = tunnel.map(|(address, tunnel)| {
                    cx.global_mut::<RemoteHosts>().register(address, tunnel)
                });
                open_panel(socket, session, tab, origin, cx)
            });
            let state = cx.global_mut::<QuickTerminal>();
            state.opening = false;
            match result {
                Ok(handle) => state.window = Some(handle),
                Err(error) => {
                    let message = format!("Could not open Quick Terminal: {error:#}");
                    eprintln!("rexorz: {message}");
                    if let Some(origin) = origin.and_then(|handle| handle.downcast::<WorkspaceUi>())
                    {
                        let _ =
                            origin.update(cx, |ui, _, cx| ui.connection_notice(Some(message), cx));
                    } else if cx.windows().is_empty() && !crate::desktop_presence::keep_alive(cx) {
                        cx.quit();
                    }
                }
            }
        });
    })
    .detach();
}

pub(crate) fn custom_style(window: &Window, cx: &App) -> bool {
    is_window(window.window_handle(), cx)
        && cx
            .global::<Preferences>()
            .text(rex_config::options::desktop::QUICK_STYLE)
            == "custom"
}

pub(crate) fn compact(window: &Window, cx: &App) -> bool {
    let id = if custom_style(window, cx) {
        rex_config::options::desktop::QUICK_DENSITY
    } else {
        rex_config::options::appearance::DENSITY
    };
    cx.global::<Preferences>().text(id) == "compact"
}

pub(crate) fn opacity(window: &Window, pane: bool, cx: &App) -> u8 {
    let prefs = cx.global::<Preferences>();
    if custom_style(window, cx) {
        prefs.integer(rex_config::options::desktop::QUICK_OPACITY) as u8
    } else {
        crate::config::theme::appearance::opacity(prefs, pane)
    }
}

fn open_panel(
    socket: PathBuf,
    session: String,
    tab: String,
    origin: Option<AnyWindowHandle>,
    cx: &mut App,
) -> Result<AnyWindowHandle> {
    let requested_display =
        (cx.global::<Preferences>().integer(QUICK_DISPLAY) as usize).checked_sub(1);
    let selected_display = requested_display.and_then(|index| cx.displays().into_iter().nth(index));
    let display = selected_display.or_else(|| {
        origin
            .and_then(|handle| {
                handle
                    .update(cx, |_, window, cx| window.display(cx))
                    .ok()
                    .flatten()
            })
            .or_else(|| cx.primary_display())
    });
    let prefs = cx.global::<Preferences>();
    let bounds = display.as_ref().map_or_else(
        || WindowBounds::centered(size(px(850.), px(380.)), cx),
        |display| {
            let area = display.bounds();
            #[cfg(target_os = "linux")]
            let area = if cx.compositor_name() == "X11" {
                x11_monitor_bounds(display.as_ref(), requested_display).unwrap_or(area)
            } else {
                area
            };
            WindowBounds::Windowed(panel_bounds(area, prefs))
        },
    );
    let work = WorkspaceWorker::start(
        socket.clone(),
        Some(session),
        false,
        WorkspaceLaunch {
            preset: prefs.client.keybind_preset,
            remote: cx.global::<RemoteHosts>().lease(&socket).is_some(),
            pinned_tab: Some(crate::workspace_worker::PinnedTab::QuickTerminal(
                tab.clone(),
            )),
            ..Default::default()
        },
    )?;
    cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            display_id: display.as_ref().map(|display| display.id()),
            kind: if cfg!(target_os = "macos") {
                WindowKind::PopUp
            } else {
                WindowKind::Floating
            },
            app_id: Some("rexorz-quick-terminal".into()),
            is_minimizable: false,
            ..Default::default()
        },
        move |window, cx| {
            window.set_window_title("Rexorz Quick Terminal");
            crate::load_system_fonts_after_first_draw(window, cx);
            window.defer(cx, move |window, cx| {
                window.activate_window();
                #[cfg(target_os = "linux")]
                set_above_x11(window, bounds.get_bounds(), cx);
            });
            cx.new(|cx| {
                let mut ui = WorkspaceUi::new(socket, Ok(work), false, window, cx);
                ui.pinned_tab = Some(tab);
                let mut was_active = window.is_window_active();
                cx.observe_window_activation(window, move |_, window, cx| {
                    let active = window.is_window_active();
                    if std::mem::replace(&mut was_active, active)
                        && !active
                        && cx.global::<Preferences>().flag(QUICK_HIDE_ON_BLUR)
                    {
                        window.remove_window();
                    }
                })
                .detach();
                ui
            })
        },
    )
    .map(Into::into)
}

fn panel_bounds(display: Bounds<Pixels>, prefs: &Preferences) -> Bounds<Pixels> {
    let panel = size(
        display.size.width * (prefs.integer(QUICK_WIDTH) as f32 / 100.),
        display.size.height * (prefs.integer(QUICK_HEIGHT) as f32 / 100.),
    );
    let available = display.size - panel;
    let offset = match prefs.text(QUICK_EDGE) {
        "bottom" => point(available.width / 2., available.height),
        "left" => point(px(0.), available.height / 2.),
        "right" => point(available.width, available.height / 2.),
        _ => point(available.width / 2., px(0.)),
    };
    Bounds {
        origin: display.origin + offset,
        size: panel,
    }
}

#[cfg(target_os = "linux")]
fn x11_monitor_bounds(
    display: &dyn gpui::PlatformDisplay,
    requested: Option<usize>,
) -> Option<Bounds<Pixels>> {
    use x11rb::{
        connection::Connection,
        protocol::{randr::ConnectionExt as _, xproto::ConnectionExt as _},
    };
    let (connection, _) = x11rb::connect(None).ok()?;
    let screen = connection
        .setup()
        .roots
        .get(u32::from(display.id()) as usize)?;
    let monitors = connection
        .randr_get_monitors(screen.root, true)
        .ok()?
        .reply()
        .ok()?
        .monitors;
    if monitors.len() < 2 {
        return None;
    }
    let current = || {
        let pointer = connection.query_pointer(screen.root).ok()?.reply().ok()?;
        monitors.iter().find(|monitor| {
            let x = i32::from(pointer.root_x) - i32::from(monitor.x);
            let y = i32::from(pointer.root_y) - i32::from(monitor.y);
            (0..i32::from(monitor.width)).contains(&x)
                && (0..i32::from(monitor.height)).contains(&y)
        })
    };
    let monitor = requested
        .and_then(|index| monitors.get(index))
        .or_else(current)
        .or_else(|| monitors.iter().find(|monitor| monitor.primary))
        .or_else(|| monitors.first())?;
    let unit = display.bounds().size.width / f32::from(screen.width_in_pixels);
    Some(Bounds::new(
        point(unit * f32::from(monitor.x), unit * f32::from(monitor.y)),
        size(
            unit * f32::from(monitor.width),
            unit * f32::from(monitor.height),
        ),
    ))
}

#[cfg(target_os = "linux")]
fn set_above_x11(window: &Window, bounds: Bounds<Pixels>, cx: &mut App) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use x11rb::{
        connection::Connection,
        protocol::xproto::{ClientMessageEvent, ConnectionExt, EventMask},
    };
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let xid = match handle.as_raw() {
        RawWindowHandle::Xcb(handle) => handle.window.get(),
        _ => return,
    };
    let position = bounds.to_device_pixels(window.scale_factor()).origin;
    cx.background_spawn(async move {
        let apply = || -> Result<()> {
            let (connection, _) = x11rb::connect(None)?;
            let root = connection.query_tree(xid)?.reply()?.root;
            let state = connection
                .intern_atom(false, b"_NET_WM_STATE")?
                .reply()?
                .atom;
            let above = connection
                .intern_atom(false, b"_NET_WM_STATE_ABOVE")?
                .reply()?
                .atom;
            let moveresize = connection
                .intern_atom(false, b"_NET_MOVERESIZE_WINDOW")?
                .reply()?
                .atom;
            let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
            // Window managers may center transient windows until the mapped client requests a position.
            let position_flags = 1 | (1 << 8) | (1 << 9) | (1 << 12);
            for (atom, data) in [
                (state, [1, above, 0, 1, 0]),
                (
                    moveresize,
                    [
                        position_flags,
                        position.x.0 as u32,
                        position.y.0 as u32,
                        0,
                        0,
                    ],
                ),
            ] {
                connection
                    .send_event(
                        false,
                        root,
                        mask,
                        ClientMessageEvent::new(32, xid, atom, data),
                    )?
                    .check()?;
            }
            connection.flush()?;
            Ok(())
        };
        if let Err(error) = apply() {
            eprintln!("rexorz: Quick Terminal stacking: {error:#}");
        }
    })
    .detach();
}
