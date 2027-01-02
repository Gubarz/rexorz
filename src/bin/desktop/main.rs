//! Native Rex workspace and pinned terminal windows.
mod action_catalog;
mod auxiliary;
mod config;
mod launch_target;
mod platform;
mod plugins;
mod presentation;
mod quick_terminal;
mod settings;
mod terminal;
mod workspace;

use anyhow::Result;
#[cfg(target_os = "linux")]
use anyhow::ensure;
use clap::{CommandFactory, FromArgMatches, Parser, error::ErrorKind};
use config::{agent_skills, custom_actions, preferences::Preferences, shortcuts, theme};
use gpui::{
    App, Application, Pixels, Window, WindowBounds, WindowDecorations, WindowOptions, prelude::*,
    px, size,
};
use platform::{
    desktop_presence, notifications, perf_trace, runtime, shell_integration, update_handoff,
};
use rex_api::endpoint::local_socket;
use rex_client::remote::reconnect::WorkspaceTunnel;
use rex_config::options;
use std::path::PathBuf;
use terminal::{
    terminal_pane::{self, PaneWorkers},
    worker::{PaneTarget, Worker},
};
use workspace::{
    forwards,
    hosts::{self, RemoteHosts},
    workspace_ui::{self, WindowRole, restore},
    workspace_worker::{self, WorkspaceLaunch, WorkspaceWorker},
};

#[derive(Parser)]
#[command(
    version = rex_client::BUILD_VERSION,
    about = "Open a Rex workspace in a GPUI window"
)]
#[group(id = "desktop_launch")]
struct Args {
    #[command(subcommand)]
    command: Option<DesktopCommand>,
    /// Bind this command in your desktop keyboard settings to show or hide Rexorz from any app.
    #[arg(long, conflicts_with_all = ["socket", "ssh", "endpoint", "session", "block", "read_only"])]
    toggle_visibility: bool,
    /// Summon or hide the desktop Quick Terminal. Can be assigned a desktop keyboard shortcut.
    #[arg(long, conflicts_with_all = ["toggle_visibility", "socket", "ssh", "endpoint", "session", "block", "read_only", "targets"])]
    quick_terminal: bool,
    /// Personal or shared Unix socket.
    #[arg(long, value_name = "PATH")]
    socket: Option<PathBuf>,
    /// Connect to a Rex server through OpenSSH.
    #[arg(long, value_name = "[USER@]HOST", conflicts_with = "socket")]
    ssh: Option<String>,
    /// Connect to a Rex host name or HTTP(S) endpoint with an optional login account.
    #[arg(long, value_name = "HOST", conflicts_with_all = ["socket", "ssh"])]
    endpoint: Option<String>,
    /// Full Rex session ID. Defaults to the server-selected session.
    #[arg(long, value_name = "ID")]
    session: Option<String>,
    /// Open just this terminal block in a dedicated window.
    #[arg(long, value_name = "ID")]
    block: Option<String>,
    /// Observe the terminal and leave input, focus, and size with the owner.
    #[arg(long)]
    read_only: bool,
    /// Open local directories or Rex session, tab and settings links.
    #[arg(value_name = "FOLDER_OR_LINK", conflicts_with_all = ["toggle_visibility", "ssh", "endpoint", "session", "block", "read_only"])]
    targets: Vec<String>,
}

#[derive(clap::Subcommand)]
enum DesktopCommand {
    /// Manage local visual plugins without opening a window.
    #[command(subcommand)]
    Plugin(plugins::PluginArgs),
    /// Manage the Rexorz companion skill without opening a window.
    Skill {
        #[command(subcommand)]
        command: agent_skills::Operation,
        #[arg(long, global = true)]
        json: bool,
    },
}

fn open_workspace_window(
    socket: PathBuf,
    session: Option<String>,
    read_only: bool,
    cx: &mut App,
) -> Result<()> {
    workspace_window(socket, session, read_only, WindowRole::Workspace, cx).map(|_| ())
}

fn initial_window_size(preferred: gpui::Size<Pixels>, cx: &App) -> gpui::Size<Pixels> {
    cx.primary_display().map_or(preferred, |display| {
        preferred.min(&display.bounds().size.map(|length| length * 0.95))
    })
}

fn workspace_window(
    socket: PathBuf,
    session: Option<String>,
    read_only: bool,
    role: WindowRole,
    cx: &mut App,
) -> Result<gpui::WindowHandle<workspace_ui::WorkspaceUi>> {
    let preset = cx.global::<Preferences>().client.keybind_preset;
    let work = WorkspaceWorker::start(
        socket.clone(),
        session,
        read_only,
        WorkspaceLaunch {
            preset,
            autostart: false,
            remote: cx.global::<RemoteHosts>().lease(&socket).is_some(),
            pinned_tab: role.worker_pin(),
            restore_session: None,
        },
    );
    open_started_workspace(socket, read_only, role, work, None, cx)
}

fn load_system_fonts_after_first_draw(window: &Window, cx: &mut App) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) {
        return;
    }
    window.defer(cx, |_, cx| {
        let text = cx.text_system().clone();
        let loaded = cx
            .background_executor()
            .spawn(async move { text.load_installed_fonts() });
        cx.spawn(async move |cx| {
            if loaded.await {
                let _ = cx.update(|cx| {
                    cx.refresh_font_layouts();
                    cx.update_global::<Preferences, _>(|_, _| ());
                });
            }
        })
        .detach();
    });
}

fn open_started_workspace(
    socket: PathBuf,
    read_only: bool,
    role: WindowRole,
    work: Result<workspace_worker::WorkspaceStartup>,
    saved: Option<restore::SavedWindow>,
    cx: &mut App,
) -> Result<gpui::WindowHandle<workspace_ui::WorkspaceUi>> {
    let background = if cx.global::<Preferences>().text(options::appearance::STYLE) == "glass" {
        gpui::WindowBackgroundAppearance::Blurred
    } else {
        gpui::WindowBackgroundAppearance::Transparent
    };
    let options = WindowOptions {
        window_background: background,
        window_bounds: Some(
            saved
                .as_ref()
                .and_then(|saved| saved.bounds(cx))
                .unwrap_or_else(|| {
                    WindowBounds::centered(initial_window_size(size(px(1100.), px(700.)), cx), cx)
                }),
        ),
        app_id: Some("rexorz".into()),
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    };
    cx.open_window(options, |window, cx| {
        desktop_presence::window_opened(window, cx);
        load_system_fonts_after_first_draw(window, cx);
        window.set_window_title(if read_only {
            "Rexorz (read-only)"
        } else {
            "Rexorz"
        });
        cx.activate(false);
        cx.new(|cx| {
            let ui = workspace_ui::WorkspaceUi::new(socket, work, read_only, role, window, cx);
            restore::track(&ui, saved, window, cx);
            ui
        })
    })
}

fn compositor_name() -> &'static str {
    #[cfg(target_os = "linux")]
    {
        gpui::guess_compositor()
    }
    #[cfg(windows)]
    {
        "Windows"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS"
    }
}

fn main() -> Result<()> {
    let handoff = update_handoff::Handoff::connect()?;
    #[cfg(unix)]
    if let Some(result) = rex_client::remote::run_ssh_askpass() {
        return result;
    }
    perf_trace::start();
    let mut matches = Args::command().get_matches();
    // Clap's args_conflicts_with_subcommands treats subcommand names after flags as folder targets.
    if let Some(command) = matches.subcommand_name()
        && matches.contains_id("desktop_launch")
    {
        Args::command()
            .error(
                ErrorKind::ArgumentConflict,
                format!("'{command}' cannot be used with desktop launch arguments"),
            )
            .exit();
    }
    let args = Args::from_arg_matches_mut(&mut matches)?;
    match args.command {
        Some(DesktopCommand::Plugin(command)) => return plugins::run_cli(command),
        Some(DesktopCommand::Skill { command, json }) => {
            let report = agent_skills::run(command)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Automatic updates: {}",
                    if report["automatic_update"] == true {
                        "on"
                    } else {
                        "off"
                    }
                );
                if let Some(skills) = report["skills"].as_array() {
                    for skill in skills {
                        println!(
                            "{}  {}",
                            skill["state"].as_str().unwrap_or_default(),
                            skill["path"].as_str().unwrap_or_default()
                        );
                    }
                }
                if let Some(message) = report["message"].as_str() {
                    println!("{message}");
                }
            }
            return Ok(());
        }
        None => (),
    }
    let mut targets = args
        .targets
        .iter()
        .map(|arg| launch_target::Target::parse(arg))
        .collect::<Result<Vec<_>>>()?;
    #[cfg(target_os = "linux")]
    if args.socket.is_none() && !targets.is_empty() && desktop_presence::forward_targets(&targets)?
    {
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    ensure!(
        gpui::guess_compositor() != "Headless",
        "rexorz needs a Wayland or X11 display"
    );
    let preferences = Preferences::load().unwrap_or_else(|e| {
        eprintln!("rexorz: {e:#}. Using default preferences.");
        Preferences::default()
    });
    perf_trace::mark("t_prefs_loaded");
    let explicit = args.socket.is_some()
        || args.ssh.is_some()
        || args.endpoint.is_some()
        || args.session.is_some()
        || args.block.is_some()
        || args.read_only
        || !targets.is_empty();
    let show_on_launch =
        explicit || args.toggle_visibility || preferences.flag(options::desktop::SHOW_WINDOW);
    let awaiting_takeover = handoff.is_some();
    let presence = if awaiting_takeover {
        None
    } else {
        let Some(launch) = desktop_presence::Launch::connect(
            explicit,
            args.toggle_visibility,
            args.quick_terminal,
        ) else {
            return Ok(());
        };
        Some(launch)
    };
    perf_trace::mark("t_presence_connect");
    {
        let _runtime = runtime::shared()?.enter();
        rex_client::remote::reconnect::install_signal_handlers()?;
    }
    let (tunnel, ssh_startup) = match (args.endpoint.as_deref(), args.ssh.as_deref()) {
        (Some(address), _) => {
            let endpoint =
                rex_client::remote::hosts::discover_desktop_address(address, |detail| {
                    eprintln!("{detail}");
                })?;
            (
                Some(WorkspaceTunnel::connect_endpoint(
                    &endpoint,
                    None,
                    |detail| {
                        eprintln!("{detail}");
                    },
                )?),
                None,
            )
        }
        (_, Some(address)) => {
            let address = address.to_owned();
            let agent = hosts::ssh_agent(&preferences)?;
            let (tunnel, ready) = WorkspaceTunnel::start_ssh(address, agent)?;
            (Some(tunnel), Some(ready))
        }
        _ => (None, None),
    };
    let socket = match &tunnel {
        Some(tunnel) => tunnel.socket().to_owned(),
        None => local_socket(args.socket.as_deref())?,
    };
    let autostart = tunnel.is_none()
        && args.socket.is_none()
        && !args.read_only
        && std::env::var_os("REX_SERVER").is_none_or(|s| s.is_empty());
    let session = if targets.is_empty()
        || !targets
            .iter()
            .all(|t| matches!(t, launch_target::Target::Folder(_)))
    {
        args.session
    } else {
        shell_integration::prepare();
        Some(
            runtime::shared()?.block_on(rex_client::folder_open::open_local_folders(
                &socket,
                targets
                    .drain(..)
                    .filter_map(|t| {
                        if let launch_target::Target::Folder(path) = t {
                            Some(path)
                        } else {
                            None
                        }
                    })
                    .collect(),
                autostart,
                shell_integration::command().as_deref(),
            ))?,
        )
    };
    let mut previous = if session.is_none()
        && args.block.is_none()
        && !args.read_only
        && tunnel.is_none()
        && preferences.flag(options::desktop::RESTORE_WINDOWS)
    {
        restore::load(&socket)
    } else {
        Vec::new()
    };
    let first = previous.pop();
    let work = (args.block.is_none() && show_on_launch && !args.quick_terminal).then(|| {
        WorkspaceWorker::start_after(
            socket.clone(),
            session.clone(),
            args.read_only,
            WorkspaceLaunch {
                preset: preferences.client.keybind_preset,
                autostart,
                remote: tunnel.is_some(),
                restore_session: first.as_ref().and_then(restore::SavedWindow::local_session),
                pinned_tab: None,
            },
            ssh_startup.clone(),
        )
    });
    let pinned = args
        .block
        .map(|block| {
            Worker::start(
                PaneTarget::Pinned {
                    socket: socket.clone(),
                    session: session.clone(),
                    block: block.clone(),
                    startup: ssh_startup,
                    remote: tunnel.is_some(),
                },
                args.read_only,
            )
            .map(|worker| (block, worker))
        })
        .transpose()?;
    let workers = PaneWorkers::default();
    let running_workers = workers.clone();
    let open_error = std::rc::Rc::new(std::cell::RefCell::new(None));
    let window_error = open_error.clone();
    let application = Application::new();
    perf_trace::mark("t_app_new_done");
    application.run(move |cx: &mut App| {
        #[cfg(windows)]
        if let Err(error) = terminal::grid::register_bundled_fonts(cx) {
            eprintln!("rexorz: could not register the bundled terminal font: {error:#}");
        }
        cx.on_app_quit(|_| {
            rex_client::remote::reconnect::shutdown_all();
            std::future::ready(())
        })
        .detach();
        cx.set_global(running_workers);
        cx.set_global(forwards::ForwardCleanup::default());
        preferences.install(cx);
        cx.set_prompt_builder(settings::confirmation::prompt);
        restore::init(cx);
        if options::terminal::FONT_FACES
            .iter()
            .any(|id| cx.global::<Preferences>().client.options.contains_key(*id))
        {
            config::fonts::load_in_background(cx);
        }
        cx.set_global(workspace_ui::ActivityChanged);
        cx.set_global(shortcuts::load_changed().unwrap_or_else(|error| {
            eprintln!("Could not load shortcuts: {error:#}");
            shortcuts::Changed::default()
        }));
        cx.set_global(notifications::Health::default());
        cx.set_global(custom_actions::Catalog::default());
        cx.background_executor()
            .spawn(async {
                if let Err(error) = agent_skills::refresh() {
                    eprintln!("rexorz agent skill: {error:#}");
                }
            })
            .detach();
        let catalog = cx
            .background_executor()
            .spawn(async { custom_actions::Catalog::load() });
        cx.spawn(async move |cx| match catalog.await {
            Ok(catalog) => {
                let _ = cx.update(|cx| cx.set_global(catalog));
            }
            Err(error) => eprintln!("rexorz: {error:#}"),
        })
        .detach();
        plugins::Plugins::start(cx, workspace::apply_plugin_effect);
        let mut hosts = RemoteHosts::default();
        let remote = args
            .endpoint
            .or(args.ssh)
            .zip(tunnel)
            .map(|(address, tunnel)| hosts.register(address, tunnel));
        cx.set_global(hosts);
        hosts::refresh_saved_hosts(cx);
        desktop_presence::Launch::prepare(socket.clone(), autostart, awaiting_takeover, cx);
        let (quick_socket, quick_autostart) = if remote.is_some() {
            (
                local_socket(None).ok(),
                std::env::var_os("REX_SERVER").is_none_or(|v| v.is_empty()),
            )
        } else {
            (Some(socket.clone()), autostart)
        };
        quick_terminal::init(quick_socket, quick_autostart, cx);
        let can_activate = presence.is_none_or(|launch| launch.start(cx));
        cx.spawn(async move |cx| {
            let _ = cx.update(|cx| {
                workspace_ui::system_appearance::init(cx);
                if !awaiting_takeover {
                    workspace_ui::updates::start(cx);
                }
                theme::import::load_in_background(cx);
            });
        })
        .detach();
        cx.on_window_closed(|cx| {
            // On X11 the close notification runs inside the platform event handler.
            // Quit on the next foreground dispatch, after that borrow is released.
            cx.spawn(async |cx| {
                let eligible = |cx: &App| {
                    cx.windows().is_empty()
                        && !workspace_ui::updates::keep_alive(cx)
                        && !desktop_presence::keep_alive(cx)
                };
                let _ = cx.update(|cx| {
                    cx.update_global::<workspace_ui::ActivityChanged, _>(|_, _| ());
                });
                loop {
                    let Ok(Some(jobs)) =
                        cx.update(|cx| eligible(cx).then(|| forwards::ForwardCleanup::pending(cx)))
                    else {
                        break;
                    };
                    if jobs.is_empty() {
                        let _ = cx.update(|cx| cx.quit());
                        break;
                    }
                    futures_util::future::join_all(jobs).await;
                }
            })
            .detach();
        })
        .detach();
        let opened = if args.quick_terminal {
            quick_terminal::toggle(cx);
            Ok(())
        } else if !show_on_launch && can_activate {
            Ok(())
        } else if let Some((block, worker)) = pinned {
            terminal_pane::open_pinned_window(
                socket,
                block,
                session,
                args.read_only,
                remote,
                worker,
                cx,
            )
        } else {
            let work = work.unwrap_or_else(|| {
                WorkspaceWorker::start(
                    socket.clone(),
                    session,
                    args.read_only,
                    WorkspaceLaunch {
                        preset: cx.global::<Preferences>().client.keybind_preset,
                        autostart,
                        remote: remote.is_some(),
                        restore_session: first
                            .as_ref()
                            .and_then(restore::SavedWindow::local_session),
                        pinned_tab: None,
                    },
                )
            });
            let first_launch = !explicit && first.is_none() && !awaiting_takeover;
            open_started_workspace(
                socket.clone(),
                args.read_only,
                WindowRole::Workspace,
                work,
                first,
                cx,
            )
            .and_then(|handle| {
                if !targets.is_empty() {
                    handle.update(cx, |ui, window, cx| ui.open_targets(targets, window, cx))?;
                }
                handle.update(cx, |ui, _, _| ui.first_launch = first_launch)?;
                for saved in previous {
                    let work = WorkspaceWorker::start(
                        socket.clone(),
                        None,
                        false,
                        WorkspaceLaunch {
                            preset: cx.global::<Preferences>().client.keybind_preset,
                            autostart: false,
                            remote: false,
                            pinned_tab: None,
                            restore_session: saved.local_session(),
                        },
                    );
                    open_started_workspace(
                        socket.clone(),
                        false,
                        WindowRole::Workspace,
                        work,
                        Some(saved),
                        cx,
                    )?;
                }
                Ok(())
            })
        };
        if let Err(error) = opened {
            *window_error.borrow_mut() = Some(error);
            cx.quit();
        } else {
            if !cx.windows().is_empty() {
                perf_trace::mark("t_window_opened");
            }
            if let Some(handoff) = handoff {
                let takeover = cx
                    .background_executor()
                    .spawn(async move { handoff.ready() });
                cx.spawn(async move |cx| {
                    let result = takeover.await;
                    let _ = cx.update(|cx| match result {
                        Ok(()) => {
                            desktop_presence::Launch::take_over(cx);
                            workspace_ui::updates::start(cx);
                        }
                        Err(error) => {
                            *window_error.borrow_mut() = Some(error);
                            cx.quit();
                        }
                    });
                })
                .detach();
            }
        }
    });
    rex_client::remote::reconnect::shutdown_all();
    let finished = workers.finish();
    let persisted = Preferences::flush();
    open_error
        .take()
        .map_or(Ok(()), Err)
        .and(finished)
        .and(persisted)
}
