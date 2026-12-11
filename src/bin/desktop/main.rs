//! Native Rex workspace and pinned terminal windows.
#[cfg_attr(not(target_os = "linux"), path = "accessibility_portable.rs")]
mod accessibility;
mod agent_skills;
mod config_file;
mod copy_mode;
mod custom_actions;
#[cfg_attr(not(target_os = "linux"), path = "desktop_presence_portable.rs")]
mod desktop_presence;
mod forward_link;
mod forwards;
mod grid;
mod hosts;
mod input;
mod layouts;
mod notifications;
mod options;
mod pairing;
mod perf_trace;
mod plugins;
mod preferences;
mod preview;
mod projects;
mod runtime;
mod settings;
#[cfg_attr(not(target_os = "linux"), path = "shell_integration_portable.rs")]
mod shell_integration;
mod shortcuts;
mod text_field;
mod theme;
#[cfg_attr(not(target_os = "linux"), path = "update_handoff_portable.rs")]
mod update_handoff;
mod worker;
mod workspace_keys;
mod workspace_ui;
mod workspace_worker;

use anyhow::Result;
#[cfg(target_os = "linux")]
use anyhow::ensure;
use clap::Parser;
use gpui::{
    App, Application, Bounds, Context, ElementInputHandler, Entity, EntityId, FocusHandle, Global,
    MouseButton, Pixels, Render, SharedString, Window, WindowBounds, WindowDecorations,
    WindowOptions, canvas, div, prelude::*, px, rgb, size,
};
use grid::{CellMetrics, GridFrame, GridPoint, Overlay};
use hosts::{RemoteHosts, open_ssh_workspace, workspace_host};
use preferences::Preferences;
use raw_window_handle::RawWindowHandle;
use rex_api::{connection::Input, endpoint::local_socket};
use rex_client::remote::reconnect::WorkspaceTunnel;
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use worker::{Command, PaneTarget, Update, Worker};
use workspace_worker::{WorkspaceCommands, WorkspaceLaunch, WorkspaceWorker};

#[derive(Parser)]
#[command(
    version = rex_client::BUILD_VERSION,
    about = "Open a Rex workspace in a GPUI window",
    args_conflicts_with_subcommands = true
)]
struct Args {
    #[command(subcommand)]
    command: Option<DesktopCommand>,
    /// Bind this command in your desktop keyboard settings to show or hide Rexorz from any app.
    #[arg(long, conflicts_with_all = ["socket", "ssh", "endpoint", "session", "block", "read_only"])]
    toggle_visibility: bool,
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
    /// Open each local directory in a separate tab of a new session.
    #[arg(long, value_name = "DIRECTORY", num_args = 0.., conflicts_with_all = ["toggle_visibility", "ssh", "endpoint", "session", "block", "read_only"])]
    open_folders: Vec<PathBuf>,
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

// A closed tab releases its socket immediately. Join any remaining terminal
// threads when the app exits so input queued before window close is flushed.
#[derive(Clone, Default)]
struct PaneWorkers(Rc<RefCell<Vec<(EntityId, Worker)>>>);
impl Global for PaneWorkers {}

impl PaneWorkers {
    fn track(&self, worker: Worker, cx: &mut Context<TerminalPane>) {
        let id = cx.entity_id();
        self.0.borrow_mut().retain(|(_, w)| !w.is_finished());
        self.0.borrow_mut().push((id, worker));
        let workers = self.clone();
        cx.on_release(move |_, _| {
            if let Some((_, worker)) = workers
                .0
                .borrow_mut()
                .iter_mut()
                .find(|(key, _)| *key == id)
            {
                worker.shutdown();
            }
        })
        .detach();
    }

    fn finish(&self) -> Result<()> {
        let mut workers = self.0.take();
        for (_, worker) in &mut workers {
            worker.shutdown();
        }
        for (_, worker) in workers {
            worker.close()?;
        }
        Ok(())
    }
}

struct PaneEndpoint {
    socket: PathBuf,
    block: String,
    remote_forwards: Option<Entity<forwards::Forwards>>,
}

struct FilesDropped;
impl gpui::EventEmitter<FilesDropped> for TerminalPane {}

enum PaneUpload {
    Paths(Vec<PathBuf>),
    Image(gpui::Image),
}

#[derive(Default)]
struct InputPresentation {
    queued: Option<Instant>,
    last_present: Option<Instant>,
}

impl InputPresentation {
    fn take(&mut self, now: Instant, focus_changed_at: Instant) -> bool {
        let Some(queued) = self.queued.take() else {
            return false;
        };
        if queued < focus_changed_at
            || now.duration_since(queued) > Duration::from_millis(250)
            || self
                .last_present
                .is_some_and(|last| now.duration_since(last) < Duration::from_millis(4))
        {
            return false;
        }
        self.last_present = Some(now);
        true
    }
}

struct TerminalPane {
    endpoint: PaneEndpoint,
    session: Option<String>,
    uploading_files: usize,
    input: input::InputState,
    input_presentation: Option<InputPresentation>,
    focus: FocusHandle,
    frame: Option<GridFrame>,
    progress: Option<rex_client::terminal::TerminalProgress>,
    // Paint the last known viewport while a previously evicted replica reconnects.
    // Input, geometry requests and selection use the live frame.
    saved_screen: Option<GridFrame>,
    find_count: usize,
    bounds: Bounds<Pixels>,
    metrics: CellMetrics,
    selection: Option<(GridPoint, GridPoint)>,
    preedit: String,
    paste_pending: bool,
    read_only: bool,
    visible: bool,
    output_watch: Arc<worker::OutputWatch>,
    commands: mpsc::UnboundedSender<Command>,
    status: Option<SharedString>,
    last_size: Option<(u16, u16, u32, u32)>,
    defer_resize: bool,
    last_focus: Option<bool>,
    focus_changed_at: std::time::Instant,
    last_theme: Option<(Arc<theme::Theme>, bool)>,
    base_font_size: f32,
    font: gpui::Font,
    cursor_defaults: (preferences::CursorShape, bool),
    cursor_period: Option<u64>,
    cursor_timer: Option<gpui::Task<()>>,
    cursor_on: bool,
    cursor_trail: Option<(GridPoint, std::time::Instant)>,
    copied_at: Option<std::time::Instant>,
    bottom_anchor: bool,
    all_selected: bool,
    copy_input: bool,
}

impl TerminalPane {
    pub(crate) fn progress(&self) -> Option<rex_client::terminal::TerminalProgress> {
        self.progress
    }

    fn drop_files(
        &mut self,
        dropped: &gpui::ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.upload(PaneUpload::Paths(dropped.paths().to_vec()), window, cx);
    }

    fn upload(&mut self, payload: PaneUpload, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.read_only || self.copy_input {
            return;
        }
        let count = match &payload {
            PaneUpload::Paths(paths) if paths.is_empty() => return,
            PaneUpload::Paths(paths) => {
                self.focus.focus(window);
                cx.emit(FilesDropped);
                paths.len()
            }
            PaneUpload::Image(_) => 1,
        };
        let socket = self.endpoint.socket.clone();
        let block = self.endpoint.block.clone();
        self.uploading_files += count;
        cx.notify();
        let upload = cx.background_spawn(async move {
            workspace_ui::run_file_task(async {
                use rex_api::files;
                match payload {
                    PaneUpload::Paths(paths) => {
                        files::upload(&socket, &session, &block, &paths).await
                    }
                    PaneUpload::Image(image) => {
                        use gpui::ImageFormat;
                        let name = match image.format {
                            ImageFormat::Png => "clipboard.png",
                            ImageFormat::Jpeg => "clipboard.jpg",
                            ImageFormat::Webp => "clipboard.webp",
                            ImageFormat::Gif => "clipboard.gif",
                            ImageFormat::Svg => "clipboard.svg",
                            ImageFormat::Bmp => "clipboard.bmp",
                            ImageFormat::Tiff => "clipboard.tiff",
                        };
                        files::upload_bytes(&socket, &session, &block, name, image.bytes).await
                    }
                }
            })
        });
        cx.spawn_in(window, async move |pane, cx| {
            let result = upload.await;
            let _ = pane.update_in(cx, |pane, window, cx| {
                pane.uploading_files -= count;
                if let Err(error) = result {
                    drop(window.prompt(
                        gpui::PromptLevel::Warning,
                        "File upload failed",
                        Some(&format!("{error:#}")),
                        &["OK"],
                        cx,
                    ));
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn attach(
        connection: &WorkspaceCommands,
        session: &str,
        endpoint: PaneEndpoint,
        read_only: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>> {
        let (worker, commands, updates) = Worker::start(
            PaneTarget::Workspace {
                connection: connection.clone(),
                session: session.to_owned(),
                block: endpoint.block.clone(),
            },
            read_only,
        )?;
        Ok(cx.new(|cx| {
            cx.global::<PaneWorkers>().clone().track(worker, cx);
            Self::new(
                window,
                cx,
                read_only,
                commands,
                updates,
                endpoint,
                Some(session.to_owned()),
            )
        }))
    }

    fn set_workspace_focus(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        if active && !self.focus.is_focused(window) {
            self.focus.focus(window);
        }
        self.report_focus(window, cx);
    }

    fn set_tab_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        self.output_watch.set_visible(visible);
        self.enqueue(Command::Visible(visible), cx);
    }

    fn displayed_frame(&self) -> Option<&GridFrame> {
        self.frame.as_ref().or(self.saved_screen.as_ref())
    }

    fn adjust_font_size(&mut self, delta: i8, window: &mut Window, cx: &mut Context<Self>) {
        let size = (self.base_font_size + f32::from(delta)).clamp(6., 96.);
        self.metrics = CellMetrics::for_font(window, size, &self.font, cx.global::<Preferences>());
        cx.notify();
    }

    fn find_text(&mut self, query: Option<String>, cx: &mut Context<Self>) {
        self.enqueue(Command::Find(query), cx);
    }

    fn find_next(&mut self, previous: bool, cx: &mut Context<Self>) {
        self.enqueue(Command::FindNext { previous }, cx);
    }

    fn scroll_pages(&mut self, count: f64, cx: &mut Context<Self>) {
        if let Some(frame) = &self.frame {
            let rows = (frame.rows as f64 * count).round() as isize;
            if rows != 0 {
                self.scroll_rows(rows, cx);
            }
        }
    }

    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        read_only: bool,
        commands: mpsc::UnboundedSender<Command>,
        mut updates: worker::PaneUpdates,
        endpoint: PaneEndpoint,
        session: Option<String>,
    ) -> Self {
        let output_watch = updates.output_watch.clone();
        let focus = cx.focus_handle();
        let prefs = cx.global::<Preferences>();
        let base_font_size = prefs.font_size;
        let font = grid::terminal_font(window, prefs);
        let metrics = CellMetrics::for_font(window, base_font_size, &font, prefs);
        let bottom_anchor = Self::anchors_at_bottom(prefs);
        let cursor_defaults = (
            prefs.cursor_shape,
            prefs.cursor_blink != preferences::BlinkSpeed::Off,
        );
        cx.on_release_in(window, |pane, window, _| {
            if let Some(frame) = pane.displayed_frame() {
                frame.release_images(window);
            }
        })
        .detach();
        let _ = commands.send(Command::CursorDefaults {
            style: cursor_defaults.0.terminal(),
            blink: cursor_defaults.1,
        });
        cx.observe_global_in::<Preferences>(window, |pane, window, cx| {
            let prefs = cx.global::<Preferences>();
            let base = prefs.font_size;
            pane.bottom_anchor = Self::anchors_at_bottom(prefs);
            if !prefs.flag(options::terminal::SMOOTH_SCROLL) && pane.input.wheel_remainder != 0. {
                pane.input.wheel_remainder = 0.;
                let _ = pane.commands.send(Command::Scroll(0));
            }
            let offset = pane.metrics.font_size - pane.base_font_size;
            pane.base_font_size = base;
            pane.font = grid::terminal_font(window, prefs);
            pane.metrics =
                CellMetrics::for_font(window, (base + offset).clamp(6., 96.), &pane.font, prefs);
            let next = (
                prefs.cursor_shape,
                prefs.cursor_blink != preferences::BlinkSpeed::Off,
            );
            if next != pane.cursor_defaults {
                pane.cursor_defaults = next;
                pane.enqueue(
                    Command::CursorDefaults {
                        style: next.0.terminal(),
                        blink: next.1,
                    },
                    cx,
                );
            }
            pane.sync_cursor_blink(cx);
            cx.notify();
        })
        .detach();
        cx.observe_window_appearance(window, |_, _, cx| cx.notify())
            .detach();
        cx.on_focus(&focus, window, |pane, window, cx| {
            pane.report_focus(window, cx)
        })
        .detach();
        cx.on_blur(&focus, window, |pane, window, cx| {
            pane.report_focus(window, cx)
        })
        .detach();
        cx.observe_window_activation(window, |pane, window, cx| pane.report_focus(window, cx))
            .detach();
        cx.spawn_in(window, async move |pane, cx| {
            while let Ok(update) = updates.recv().await {
                if pane
                    .update_in(cx, |pane, window, cx| {
                        let mut present_input = false;
                        match update {
                            Update::OwnershipReleased => {
                                // Reclaim the visible size/theme once another viewer could have changed them.
                                pane.last_size = None;
                                pane.last_theme = None;
                            }
                            Update::Session(session) => pane.session = Some(session),
                            Update::Progress(progress) => pane.progress = progress,
                            Update::Frame(frame) => {
                                if let Some(previous) = pane.displayed_frame() {
                                    frame.replace_images(previous, window);
                                }
                                pane.saved_screen = None;
                                if pane.frame.is_none() {
                                    pane.status = None;
                                }
                                pane.find_count = frame.find.count;
                                if let Some(from) =
                                    pane.frame.as_ref().and_then(|previous| previous.cursor)
                                    && Some(from) != frame.cursor
                                {
                                    pane.cursor_trail = Some((from, std::time::Instant::now()));
                                }
                                pane.frame = Some(frame);
                                pane.sync_cursor_blink(cx);
                                #[cfg(windows)]
                                if pane.visible {
                                    window.request_frame_for_output();
                                }
                                present_input = pane.input_presentation.as_mut().is_some_and(|p| {
                                    p.queued.is_some()
                                        && p.take(Instant::now(), pane.focus_changed_at)
                                }) && pane.visible
                                    && pane.focus.is_focused(window)
                                    && window.is_window_active();
                            }
                            Update::CopyStopped(message) => {
                                pane.cancel_mouse_drag(cx);
                                pane.copy_input = false;
                                pane.all_selected = false;
                                if let Some(error) = message {
                                    pane.status = Some(error.into());
                                }
                            }
                            Update::Clipboard(text) => {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                pane.copied_at = Some(std::time::Instant::now());
                            }
                            Update::MouseClipboard(text) => pane.copy_mouse_selection(text, cx),
                            Update::ProgramClipboard(write) => {
                                if !pane.read_only
                                    && pane.visible
                                    && pane.last_focus == Some(true)
                                    && pane.focus_changed_at <= write.received
                                    && pane.focus.is_focused(window)
                                    && window.is_window_active()
                                {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                        write.text.clone(),
                                    ));
                                }
                                return;
                            }
                            Update::Status(message) => {
                                pane.status = message.map(SharedString::from)
                            }
                        }
                        cx.notify();
                        if present_input {
                            // Defer until the updated pane is back in the entity store.
                            let focus = pane.focus.clone();
                            window.defer(cx, move |window, cx| {
                                if window.is_window_active() && focus.is_focused(window) {
                                    window.present_if_dirty(cx);
                                }
                            });
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        Self {
            endpoint,
            session,
            uploading_files: 0,
            input: Default::default(),
            input_presentation: raw_window_handle::HasWindowHandle::window_handle(window)
                .is_ok_and(|handle| {
                    matches!(
                        handle.as_raw(),
                        RawWindowHandle::Wayland(_)
                            | RawWindowHandle::Xcb(_)
                            | RawWindowHandle::Xlib(_)
                    )
                })
                .then(InputPresentation::default),
            focus,
            frame: None,
            output_watch,
            progress: None,
            saved_screen: None,
            find_count: 0,
            bounds: Bounds::default(),
            metrics,
            font,
            cursor_defaults,
            cursor_period: None,
            cursor_timer: None,
            cursor_on: true,
            cursor_trail: None,
            copied_at: None,
            bottom_anchor,
            selection: None,
            preedit: String::new(),
            paste_pending: false,
            read_only,
            visible: true,
            commands,
            status: Some("Connecting to Rex…".into()),
            last_size: None,
            defer_resize: false,
            last_focus: None,
            focus_changed_at: std::time::Instant::now(),
            last_theme: None,
            base_font_size,
            all_selected: false,
            copy_input: false,
        }
    }

    fn enqueue(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.commands.send(command).is_err() && self.status.is_none() {
            self.status = Some("Rex disconnected".into());
            cx.notify();
        }
    }

    fn send(&mut self, input: Input, cx: &mut Context<Self>) {
        self.queue_input(input, None, cx);
    }

    fn queue_input(
        &mut self,
        input: Input,
        reply: Option<tokio::sync::oneshot::Sender<anyhow::Result<()>>>,
        cx: &mut Context<Self>,
    ) {
        if self.copy_input
            && matches!(
                input,
                Input::Paste(_)
                    | Input::Key(_)
                    | Input::DirectKey(_)
                    | Input::KeySequence { .. }
                    | Input::Mouse(_)
                    | Input::Wheel(_)
            )
        {
            return;
        }
        if matches!(&input, Input::Paste(_))
            || matches!(&input,Input::Key(key)|Input::DirectKey(key)|Input::KeySequence{key,..} if key.action != rex_api::connection::KeyAction::Release)
        {
            self.clear_all_selection(cx);
        }
        // A new pane's worker queues typing until its initial snapshot arrives.
        // Each worker belongs to one attachment, including across reconnects.
        let keyboard = matches!(
            &input,
            Input::Paste(_) | Input::Key(_) | Input::DirectKey(_) | Input::KeySequence { .. }
        );
        let bootstrap = matches!(&input, Input::Resize { .. } | Input::Theme(_));
        if !self.read_only && (self.frame.is_some() || keyboard || bootstrap) {
            // The next real terminal frame can beat the compositor's next frame callback.
            // One physical press or IME commit arms one opportunity for the focused pane.
            if let Some(presentation) = &mut self.input_presentation
                && self.visible
                && self.last_focus == Some(true)
                && matches!(&input, Input::Key(key) | Input::KeySequence {key, ..} if key.action == rex_api::connection::KeyAction::Press)
            {
                presentation.queued = Some(Instant::now());
            }
            let preview_resize = matches!(&input, Input::Resize { .. })
                && cx
                    .global::<Preferences>()
                    .flag(options::terminal::SMOOTH_RESIZE);
            self.enqueue(
                Command::Input {
                    event: input,
                    reply,
                    preview_resize,
                },
                cx,
            );
        }
    }

    fn clear_all_selection(&mut self, cx: &mut Context<Self>) {
        self.cancel_mouse_drag(cx);
        if self.selection.take().is_some() {
            cx.notify();
        }
        if std::mem::take(&mut self.all_selected) {
            self.enqueue(Command::ClearSelection, cx);
        }
    }

    fn scroll_rows(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.enqueue(Command::Scroll(delta), cx);
    }

    fn jump_prompt(&mut self, previous: bool, cx: &mut Context<Self>) {
        if !self.copy_input && self.frame.is_some() {
            self.enqueue(Command::JumpPrompt { previous }, cx);
        }
    }

    fn report_focus(&mut self, window: &Window, cx: &mut Context<Self>) {
        let focused = window.is_window_active() && self.focus.is_focused(window);
        if self.frame.is_some() && self.last_focus != Some(focused) {
            self.last_focus = Some(focused);
            self.focus_changed_at = std::time::Instant::now();
            self.sync_cursor_blink(cx);
            self.on_input_focus(focused, cx);
        }
    }

    fn sync_cursor_blink(&mut self, cx: &mut Context<Self>) {
        let prefs = cx.global::<Preferences>();
        let period = prefs
            .cursor_blink
            .millis(prefs.cursor_interval_ms)
            .filter(|_| {
                self.last_focus == Some(true)
                    && !self.copy_input
                    && self
                        .frame
                        .as_ref()
                        .is_some_and(|frame| frame.cursor_blinking)
            });
        if period == self.cursor_period {
            return;
        }
        self.cursor_timer = None;
        self.cursor_period = period;
        self.cursor_on = true;
        if let Some(ms) = period {
            let executor = cx.background_executor().clone();
            self.cursor_timer = Some(cx.spawn(async move |pane, cx| {
                loop {
                    executor.timer(std::time::Duration::from_millis(ms)).await;
                    if pane
                        .update(cx, |pane, cx| {
                            pane.cursor_on = !pane.cursor_on;
                            cx.notify();
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }

    fn anchors_at_bottom(prefs: &Preferences) -> bool {
        prefs.flag(options::general::DEVELOPER) && prefs.text(options::terminal::ANCHOR) == "bottom"
    }

    fn grid_bounds(&self) -> Bounds<Pixels> {
        let mut bounds = self.bounds;
        if let Some(frame) = &self.frame {
            if self.bottom_anchor {
                bounds.origin.y +=
                    (bounds.size.height - self.metrics.height * f32::from(frame.rows)).max(px(0.));
            }
            bounds.origin.y -= self.metrics.height * frame.scroll_fraction;
        }
        bounds
    }

    fn layout(&mut self, bounds: Bounds<Pixels>, window: &Window, cx: &mut Context<Self>) {
        self.bounds = bounds;
        self.report_focus(window, cx);
        if self.read_only
            || self.defer_resize
            || bounds.size.width <= px(0.)
            || bounds.size.height <= px(0.)
        {
            return;
        }
        let metrics = self.metrics;
        let cell_pixels = |length: Pixels| {
            (f32::from(length) * window.scale_factor())
                .round()
                .clamp(1., 65535.) as u32
        };
        let cols = (bounds.size.width / metrics.width)
            .floor()
            .clamp(1., 65535.) as u16;
        let rows = (bounds.size.height / metrics.height)
            .floor()
            .clamp(1., 65535.) as u16;
        let cell_width_px = cell_pixels(metrics.width);
        let cell_height_px = cell_pixels(metrics.height);
        let desired = (cols, rows, cell_width_px, cell_height_px);
        if self.last_size != Some(desired) {
            self.last_size = Some(desired);
            self.send(
                Input::Resize {
                    cols,
                    rows,
                    cell_width_px,
                    cell_height_px,
                },
                cx,
            );
        }
        let theme = theme::current(window, cx);
        let extended = cx.global::<Preferences>().extended_palette(theme.dark);
        if self
            .last_theme
            .as_ref()
            .is_none_or(|(previous, flag)| !Arc::ptr_eq(previous, &theme) || *flag != extended)
        {
            self.send(Input::Theme(theme.wire(extended)), cx);
            self.last_theme = Some((theme, extended));
        }
    }
}

impl Render for TerminalPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = cx.entity();
        let view = cx.entity();
        div()
            .id("terminal")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_any_mouse_down(cx.listener(Self::on_mouse_down))
            .capture_any_mouse_up(cx.listener(Self::on_mouse_up))
            .map(|element| {
                MouseButton::all()
                    .into_iter()
                    .fold(element, |element, button| {
                        element.on_mouse_up_out(button, cx.listener(Self::on_mouse_up))
                    })
            })
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll_wheel(cx.listener(Self::on_scroll_wheel))
            .when(
                !self.read_only && !self.copy_input && self.frame.is_some(),
                |el| el.on_drop(cx.listener(Self::drop_files)),
            )
            .child(
                canvas(
                    move |bounds, window, cx| {
                        layout.update(cx, |pane, cx| pane.layout(bounds, window, cx))
                    },
                    move |bounds, (), window, cx| {
                        let selection = view.clone();
                        window.on_mouse_event(
                            move |event: &gpui::MouseMoveEvent,
                                  phase: gpui::DispatchPhase,
                                  _,
                                  cx| {
                                if phase.capture() && selection.read(cx).is_selecting() {
                                    selection
                                        .update(cx, |pane, cx| pane.on_selection_move(event, cx));
                                }
                            },
                        );
                        let pane = view.read(cx);
                        let focus = pane.focus.clone();
                        let handler = ElementInputHandler::new(bounds, view.clone());
                        window.handle_input(&focus, handler, cx);
                        if let Some(frame) = pane.displayed_frame().cloned() {
                            let font = pane.font.clone();
                            let metrics = pane.metrics;
                            let preedit = pane.preedit.clone();
                            let selection = pane.selection;
                            let prefs = cx.global::<Preferences>();
                            let config = prefs
                                .render
                                .get_or_init(|| Arc::new(grid::RenderConfig::read(prefs)))
                                .clone();
                            let progress = |start: std::time::Instant, duration: f32| {
                                let t = start.elapsed().as_secs_f32() / duration;
                                (t < 1.).then_some(t)
                            };
                            let copy_flash = pane
                                .copied_at
                                .filter(|_| config.copy_animation)
                                .and_then(|start| progress(start, 0.45));
                            let trail = pane
                                .cursor_trail
                                .filter(|_| config.cursor_shaders)
                                .and_then(|(from, start)| Some((from, progress(start, 0.24)?)));
                            if copy_flash.is_some() || trail.is_some() {
                                window.request_animation_frame();
                            }
                            let theme = pane
                                .last_theme
                                .as_ref()
                                .map(|(theme, _)| theme.clone())
                                .unwrap_or_else(|| theme::current(window, cx));
                            let overlay = Overlay {
                                font: &font,
                                cursor_on: pane.cursor_on || pane.copy_input,
                                forced_cursor: cx
                                    .global::<Preferences>()
                                    .force_cursor_shape
                                    .then(|| pane.cursor_defaults.0.visual())
                                    .filter(|_| !pane.copy_input),
                                selection,
                                copy_flash,
                                trail,
                                vertical_offset: pane.grid_bounds().origin.y - bounds.origin.y,
                                preedit: &preedit,
                                theme: &theme,
                                config: &config,
                            };
                            let start = perf_trace::begin_frame();
                            frame.paint(bounds, metrics, overlay, window, cx);
                            perf_trace::end_frame(start);
                            static PAINTED: std::sync::atomic::AtomicBool =
                                std::sync::atomic::AtomicBool::new(false);
                            perf_trace::first("t_first_terminal_frame_painted", &PAINTED);
                        }
                    },
                )
                .size_full(),
            )
            .when_some(
                self.status.clone().or_else(|| match self.uploading_files {
                    0 => None,
                    1 => Some("Uploading file…".into()),
                    n => Some(format!("Uploading {n} files…").into()),
                }),
                |el, message| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .p_2()
                            .bg(rgb(0x23262b))
                            .text_color(rgb(0xf0f1f3))
                            .child(workspace_ui::connection_notice::render(
                                "pane-connection-status",
                                &message,
                                workspace_ui::Chrome::appearance(window, cx),
                            )),
                    )
                },
            )
    }
}

fn open_workspace_window(
    socket: PathBuf,
    session: Option<String>,
    read_only: bool,
    cx: &mut App,
) -> Result<()> {
    workspace_window(socket, session, read_only, None, cx).map(|_| ())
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
    pinned: Option<String>,
    cx: &mut App,
) -> Result<gpui::WindowHandle<workspace_ui::WorkspaceUi>> {
    let preset = cx.global::<Preferences>().keybind_preset;
    let work = WorkspaceWorker::start(
        socket.clone(),
        session,
        read_only,
        WorkspaceLaunch {
            preset,
            autostart: false,
            remote: cx.global::<RemoteHosts>().lease(&socket).is_some(),
            pinned_tab: pinned.clone(),
        },
    );
    open_started_workspace(socket, read_only, pinned, work, cx)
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
    pinned: Option<String>,
    work: Result<workspace_worker::WorkspaceStartup>,
    cx: &mut App,
) -> Result<gpui::WindowHandle<workspace_ui::WorkspaceUi>> {
    let background = if cx.global::<Preferences>().text(options::appearance::STYLE) == "glass" {
        gpui::WindowBackgroundAppearance::Blurred
    } else {
        gpui::WindowBackgroundAppearance::Transparent
    };
    let options = WindowOptions {
        window_background: background,
        window_bounds: Some(WindowBounds::centered(
            initial_window_size(size(px(1100.), px(700.)), cx),
            cx,
        )),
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
            let mut ui = workspace_ui::WorkspaceUi::new(socket, work, read_only, window, cx);
            ui.pinned_tab = pinned;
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
    let args = Args::parse();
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
        || !args.open_folders.is_empty();
    let show_on_launch =
        explicit || args.toggle_visibility || preferences.flag(options::desktop::SHOW_WINDOW);
    let awaiting_takeover = handoff.is_some();
    let presence = if awaiting_takeover {
        None
    } else {
        let Some(launch) = desktop_presence::Launch::connect(explicit, args.toggle_visibility)
        else {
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
    let session = if args.open_folders.is_empty() {
        args.session
    } else {
        shell_integration::prepare();
        Some(
            runtime::shared()?.block_on(rex_client::folder_open::open_local_folders(
                &socket,
                args.open_folders,
                autostart,
                shell_integration::command().as_deref(),
            ))?,
        )
    };
    let work = (args.block.is_none() && show_on_launch).then(|| {
        WorkspaceWorker::start_after(
            socket.clone(),
            session.clone(),
            args.read_only,
            WorkspaceLaunch {
                preset: preferences.keybind_preset,
                autostart,
                remote: tunnel.is_some(),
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
        if let Err(error) = grid::register_bundled_fonts(cx) {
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
        if cx
            .global::<Preferences>()
            .text(options::terminal::FONT_STYLE)
            != "Regular"
        {
            options::terminal::load_in_background(cx);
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
        plugins::Plugins::start(cx);
        let mut hosts = RemoteHosts::default();
        let remote = args
            .endpoint
            .or(args.ssh)
            .zip(tunnel)
            .map(|(address, tunnel)| hosts.register(address, tunnel));
        cx.set_global(hosts);
        hosts::refresh_saved_hosts(cx);
        desktop_presence::Launch::prepare(socket.clone(), autostart, awaiting_takeover, cx);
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
        let opened = if !show_on_launch && can_activate {
            Ok(())
        } else if let Some((block, (worker, commands, updates))) = pinned {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(900.), px(560.)),
                    cx,
                ))),
                app_id: Some("rexorz".into()),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                desktop_presence::window_opened(window, cx);
                load_system_fonts_after_first_draw(window, cx);
                window.set_window_title(if args.read_only {
                    "Rexorz (read-only)"
                } else {
                    "Rexorz"
                });
                cx.activate(false);
                cx.new(|cx| {
                    let remote_forwards = remote.map(|remote| {
                        cx.on_release(move |_, _| drop(remote)).detach();
                        cx.new(|cx| forwards::Forwards::new(socket.clone(), cx))
                    });
                    cx.global::<PaneWorkers>().clone().track(worker, cx);
                    let pane = TerminalPane::new(
                        window,
                        cx,
                        args.read_only,
                        commands,
                        updates,
                        PaneEndpoint {
                            socket,
                            block,
                            remote_forwards,
                        },
                        session,
                    );
                    pane.focus.focus(window);
                    pane
                })
            })
            .map(|_| ())
        } else {
            let work = work.unwrap_or_else(|| {
                WorkspaceWorker::start(
                    socket.clone(),
                    session,
                    args.read_only,
                    WorkspaceLaunch {
                        preset: cx.global::<Preferences>().keybind_preset,
                        autostart,
                        remote: remote.is_some(),
                        pinned_tab: None,
                    },
                )
            });
            open_started_workspace(socket, args.read_only, None, work, cx).map(|_| ())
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

#[cfg(test)]
mod input_presentation_tests {
    use super::*;

    #[test]
    fn presents_one_fresh_key_per_interval_while_focus_stays_on_the_pane() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut p = InputPresentation::default();
        assert!(!p.take(at(0), start));
        p.queued = Some(at(0));
        assert!(p.take(at(3), start));
        assert!(!p.take(at(3), start));
        p.queued = Some(at(4));
        assert!(!p.take(at(5), start));
        p.queued = Some(at(6));
        assert!(!p.take(at(6), start));
        p.queued = Some(at(7));
        assert!(p.take(at(7), start));
        assert!(!p.take(at(20), start));
        p.queued = Some(at(20));
        assert!(!p.take(at(22), at(21)));

        p.queued = Some(at(23));
        assert!(!p.take(at(500), at(21)));
        p.queued = Some(at(501));
        assert!(p.take(at(701), at(21)));
    }
}
