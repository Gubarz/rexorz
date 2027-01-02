//! Terminal pane lifecycle, rendering and window attachment.

mod block_drag;
pub(crate) mod input;
mod paste;
mod scrollbar;
mod uploads;

use crate::{
    config::preferences::Preferences,
    config::theme,
    platform::desktop_presence,
    platform::perf_trace,
    terminal::grid::{self, CellMetrics, GridFrame, Overlay},
    terminal::worker::{self, Command, PaneTarget, Update, Worker},
    workspace::forwards,
    workspace::hosts::RemoteHost,
    workspace::workspace_ui,
    workspace::workspace_worker::WorkspaceCommands,
};
use anyhow::Result;
use ghostty_vt::{render::CursorVisualStyle, terminal::CursorStyle};
use gpui::{
    App, Bounds, Context, ElementInputHandler, Entity, EntityId, FocusHandle, Global, MouseButton,
    Pixels, Render, SharedString, Window, WindowBounds, WindowOptions, canvas, div, prelude::*, px,
    rgb, size,
};
use raw_window_handle::RawWindowHandle;
use rex_api::connection::Input;
use rex_config::{
    options,
    preferences::{BlinkSpeed, CursorShape},
    theme::Theme,
};
use rex_terminal_model::{TerminalProgress, selection::GridPoint};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

fn terminal_cursor_style(shape: CursorShape) -> CursorStyle {
    match shape {
        CursorShape::Block => CursorStyle::Block,
        CursorShape::Bar => CursorStyle::Bar,
        CursorShape::Underline => CursorStyle::Underline,
    }
}

fn visual_cursor_style(shape: CursorShape) -> CursorVisualStyle {
    match shape {
        CursorShape::Block => CursorVisualStyle::Block,
        CursorShape::Bar => CursorVisualStyle::Bar,
        CursorShape::Underline => CursorVisualStyle::Underline,
    }
}

// A closed tab releases its socket immediately. Join any remaining terminal
// threads when the app exits so input queued before window close is flushed.
#[derive(Clone, Default)]
pub(crate) struct PaneWorkers(Rc<RefCell<Vec<(EntityId, Worker)>>>);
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

    pub(crate) fn finish(&self) -> Result<()> {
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

pub(crate) struct PaneEndpoint {
    pub(crate) socket: PathBuf,
    pub(crate) block: String,
    pub(crate) remote_forwards: Option<Entity<forwards::Forwards>>,
}

// Pane replicas can be evicted while their tabs are cold. The block ID survives that eviction.
#[derive(Default)]
struct FontScale {
    zoom: i8,
    panes: std::collections::HashMap<String, i8>,
}
impl Global for FontScale {}

impl FontScale {
    fn size(block: &str, cx: &App) -> f32 {
        let base = cx.global::<Preferences>().terminal.font_size;
        let Some(scale) = cx.try_global::<Self>() else {
            return base;
        };
        let pane = scale.panes.get(block).copied().unwrap_or_default();
        (base + f32::from(pane)).clamp(6., 96.)
    }

    fn step(current: i8, delta: i8) -> i8 {
        if delta == 0 {
            0
        } else {
            (current + delta).clamp(-6, 32)
        }
    }
}

pub(crate) struct ChooseUploadedPath;
impl gpui::EventEmitter<ChooseUploadedPath> for TerminalPane {}

pub(crate) struct FilesDropped;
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

pub(crate) struct TerminalPane {
    pub(crate) endpoint: PaneEndpoint,
    pub(crate) file_drag: block_drag::Capabilities,
    drag_origin: Option<GridPoint>,
    pub(crate) session: Option<String>,
    uploads: Vec<uploads::Transfer>,
    upload_list_open: bool,
    input: input::InputState,
    input_presentation: Option<InputPresentation>,
    pub(crate) focus: FocusHandle,
    pub(crate) frame: Option<GridFrame>,
    progress: Option<TerminalProgress>,
    // Paint the last known viewport while a previously evicted replica reconnects.
    // Input, geometry requests and selection use the live frame.
    saved_screen: Option<GridFrame>,
    pub(crate) find_count: usize,
    pub(crate) bounds: Bounds<Pixels>,
    pub(crate) surface: grid::PaneSurface,
    pub(crate) metrics: CellMetrics,
    pub(crate) selection: Option<(GridPoint, GridPoint)>,
    pub(crate) preedit: String,
    paste_pending: bool,
    clipboard_prompt: bool,
    pub(crate) read_only: bool,
    pub(crate) visible: bool,
    pub(crate) output_watch: Arc<worker::OutputWatch>,
    commands: mpsc::UnboundedSender<Command>,
    status: Option<SharedString>,
    last_size: Option<(u16, u16, u32, u32)>,
    pub(crate) defer_resize: bool,
    last_focus: Option<bool>,
    focus_changed_at: std::time::Instant,
    last_theme: Option<(Arc<Theme>, bool)>,
    font: gpui::Font,
    cursor_defaults: (CursorShape, bool),
    cursor_period: Option<u64>,
    cursor_timer: Option<gpui::Task<()>>,
    cursor_on: bool,
    cursor_trail: Option<(GridPoint, std::time::Instant)>,
    copied_at: Option<std::time::Instant>,
    bottom_anchor: bool,
    all_selected: bool,
    pub(crate) copy_input: bool,
}

impl TerminalPane {
    pub(crate) fn progress(&self) -> Option<TerminalProgress> {
        self.progress
    }

    pub(crate) fn restore_screen(&mut self, frame: GridFrame) {
        self.saved_screen = Some(frame);
        self.status = None;
    }

    pub(crate) fn can_present_focused_input(&self, window: &Window) -> bool {
        self.input_presentation.is_some() && self.visible && self.focus.is_focused(window)
    }

    pub(crate) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.all_selected = true;
        self.selection = None;
        self.enqueue(Command::SelectAll, cx);
        cx.notify();
    }

    pub(crate) fn attach(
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

    pub(crate) fn set_workspace_focus(
        &mut self,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if active && !self.focus.is_focused(window) {
            self.focus.focus(window);
        }
        self.report_focus(window, cx);
    }

    pub(crate) fn set_tab_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        self.output_watch.set_visible(visible);
        self.enqueue(Command::Visible(visible), cx);
    }

    pub(crate) fn displayed_frame(&self) -> Option<&GridFrame> {
        self.frame.as_ref().or(self.saved_screen.as_ref())
    }

    pub(crate) fn adjust_font_size(&self, delta: i8, cx: &mut App) {
        let offsets = &mut cx.default_global::<FontScale>().panes;
        let block = &self.endpoint.block;
        let next = FontScale::step(offsets.get(block).copied().unwrap_or_default(), delta);
        if next == 0 {
            offsets.remove(block);
        } else {
            offsets.insert(block.clone(), next);
        }
    }

    pub(crate) fn adjust_zoom(delta: i8, cx: &mut App) {
        let scale = cx.default_global::<FontScale>();
        scale.zoom = if delta == 0 {
            0
        } else {
            (scale.zoom + delta).clamp(-5, 20)
        };
        let zoom = 1. + f32::from(scale.zoom) / 10.;
        Window::set_content_zoom(zoom, cx);
    }

    pub(crate) fn find_text(&mut self, query: Option<String>, cx: &mut Context<Self>) {
        self.enqueue(Command::Find(query), cx);
    }

    pub(crate) fn find_next(&mut self, previous: bool, cx: &mut Context<Self>) {
        self.enqueue(Command::FindNext { previous }, cx);
    }

    pub(crate) fn scroll_pages(&mut self, count: f64, cx: &mut Context<Self>) {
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
        let font_size = FontScale::size(&endpoint.block, cx);
        let font = grid::terminal_font(window, prefs);
        let metrics = CellMetrics::for_font(window, font_size, &font, prefs);
        let bottom_anchor = Self::anchors_at_bottom(prefs);
        let cursor_defaults = (
            prefs.terminal.cursor_shape,
            prefs.terminal.cursor_blink != BlinkSpeed::Off,
        );
        cx.on_release_in(window, |pane, window, _| {
            if let Some(frame) = pane.displayed_frame() {
                frame.release_images(window);
            }
        })
        .detach();
        let _ = commands.send(Command::CursorDefaults {
            style: terminal_cursor_style(cursor_defaults.0),
            blink: cursor_defaults.1,
        });
        cx.observe_global_in::<FontScale>(window, |pane, window, cx| {
            let size = FontScale::size(&pane.endpoint.block, cx);
            if pane.metrics.font_size != size {
                pane.metrics =
                    CellMetrics::for_font(window, size, &pane.font, cx.global::<Preferences>());
                cx.notify();
            }
        })
        .detach();
        cx.observe_global_in::<Preferences>(window, |pane, window, cx| {
            let prefs = cx.global::<Preferences>();
            pane.bottom_anchor = Self::anchors_at_bottom(prefs);
            if !prefs.flag(options::terminal::SMOOTH_SCROLL) && pane.input.wheel_remainder != 0. {
                pane.input.wheel_remainder = 0.;
                let _ = pane.commands.send(Command::Scroll(0));
            }
            let size = FontScale::size(&pane.endpoint.block, cx);
            pane.font = grid::terminal_font(window, prefs);
            pane.metrics = CellMetrics::for_font(window, size, &pane.font, prefs);
            let next = (
                prefs.terminal.cursor_shape,
                prefs.terminal.cursor_blink != BlinkSpeed::Off,
            );
            if next != pane.cursor_defaults {
                pane.cursor_defaults = next;
                pane.enqueue(
                    Command::CursorDefaults {
                        style: terminal_cursor_style(next.0),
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
                                if let Some(previous) = &pane.frame {
                                    pane.input.retain_selection(
                                        &mut pane.selection,
                                        previous,
                                        &frame,
                                    );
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
                            Update::ClipboardQuery(target, received) => {
                                pane.answer_clipboard_query(target, received, window, cx);
                                return;
                            }
                            Update::ProgramClipboard(text, received) => {
                                if !pane.read_only
                                    && pane.visible
                                    && pane.last_focus == Some(true)
                                    && pane.focus_changed_at <= received
                                    && pane.copied_at.is_none_or(|at| at <= received)
                                    && pane.focus.is_focused(window)
                                    && window.is_window_active()
                                {
                                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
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
            uploads: Vec::new(),
            upload_list_open: false,
            file_drag: Default::default(),
            drag_origin: None,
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
            clipboard_prompt: false,
            read_only,
            visible: true,
            commands,
            status: Some("Connecting to Rex…".into()),
            last_size: None,
            surface: grid::PaneSurface::default(),
            defer_resize: false,
            last_focus: None,
            focus_changed_at: std::time::Instant::now(),
            last_theme: None,
            all_selected: false,
            copy_input: false,
        }
    }

    pub(crate) fn enqueue(&mut self, command: Command, cx: &mut Context<Self>) {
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
        if keyboard
            && !matches!(&input, Input::Key(key) | Input::DirectKey(key) | Input::KeySequence { key, .. } if key.action != rex_api::connection::KeyAction::Press)
        {
            self.reclaim_size(cx);
        }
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

    /// Another viewer can take the size while this pane keeps its focus. Using
    /// the pane again takes it back, or the grid would stay clipped to this view.
    fn reclaim_size(&mut self, cx: &mut Context<Self>) {
        if let (Some(frame), Some((cols, rows, ..))) = (&self.frame, self.last_size)
            && (frame.cols, frame.rows) != (cols, rows)
        {
            self.send(Input::TakeOwnership, cx);
        }
    }

    pub(crate) fn clear_all_selection(&mut self, cx: &mut Context<Self>) {
        self.cancel_mouse_drag(cx);
        if self.selection.take().is_some() {
            cx.notify();
        }
        if std::mem::take(&mut self.all_selected) {
            self.enqueue(Command::ClearSelection, cx);
        }
    }

    pub(crate) fn scroll_rows(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.enqueue(Command::Scroll(delta), cx);
    }

    pub(crate) fn jump_prompt(&mut self, previous: bool, cx: &mut Context<Self>) {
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
            .terminal
            .cursor_blink
            .millis(prefs.terminal.cursor_interval_ms)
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

    pub(crate) fn grid_bounds(&self) -> Bounds<Pixels> {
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
        let extended = cx
            .global::<Preferences>()
            .themes
            .extended_palette(theme.dark);
        if self
            .last_theme
            .as_ref()
            .is_none_or(|(previous, flag)| !Arc::ptr_eq(previous, &theme) || *flag != extended)
        {
            self.send(Input::Theme(theme::wire(&theme, extended)), cx);
            self.last_theme = Some((theme, extended));
        }
    }
}

fn pane_overlay(c: workspace_ui::Chrome) -> gpui::Div {
    div()
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(c.line))
        .bg(rgb(c.panel))
        .text_color(rgb(c.text))
        .text_size(px(13.))
}

impl Render for TerminalPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let layout = cx.entity();
        let view = cx.entity();
        let scrollbar = self.scrollbar(cx);
        if scrollbar.is_none() {
            self.input.scrollbar_grab = None;
        }
        // The canvas spans the body. Input and the scrollbar retain their inset hit area.
        let surface = self.surface;
        let input = div()
            .id("terminal")
            .map(|element| self.file_drag_handlers(element, window, cx))
            .track_focus(&self.focus)
            .absolute()
            .left(surface.padding_x)
            .right_0()
            .top(surface.top)
            .bottom(surface.bottom)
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
            .children(scrollbar)
            .when(!self.uploads.is_empty(), |el| {
                el.child(self.upload_list(window, cx))
            })
            .when_some(self.status.clone(), |el, message| {
                let c = workspace_ui::Chrome::appearance(window, cx);
                el.child(
                    pane_overlay(c)
                        .absolute()
                        .occlude()
                        .when(self.uploads.is_empty(), |notice| notice.top(px(8.)))
                        .when(!self.uploads.is_empty(), |notice| notice.bottom(px(8.)))
                        .left(px(8.))
                        .max_w(gpui::relative(0.94))
                        .p_2()
                        .child(workspace_ui::connection_notice::render(
                            "pane-connection-status",
                            &message,
                            c,
                        )),
                )
            });

        div().size_full().relative().overflow_hidden()
            .child(
                canvas(
                    move |bounds, window, cx| {
                        layout.update(cx, |pane, cx| pane.layout(surface.viewport(bounds), window, cx))
                    },
                    move |bounds, (), window, cx| {
                        let selection = view.clone();
                        window.on_mouse_event(
                            move |event: &gpui::MouseMoveEvent,
                                  phase: gpui::DispatchPhase,
                                  _,
                                  cx| {
                                if phase.capture() {
                                    if selection.read(cx).input.scrollbar_grab.is_some() {
                                        selection.update(cx, |pane, cx| pane.move_scrollbar(event, cx));
                                    } else if selection.read(cx).is_selecting() {
                                        selection.update(cx, |pane, cx| pane.on_selection_move(event, cx));
                                    }
                                }
                            },
                        );
                        let pane = view.read(cx);
                        let focus = pane.focus.clone();
                        let handler = ElementInputHandler::new(pane.bounds, view.clone());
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
                            let moving_cursor = pane.cursor_trail
                                .filter(|_| config.cursor_smooth && !pane.copy_input && crate::workspace::workspace_ui::system_appearance::animations_enabled())
                                .and_then(|(from, start)| Some((from, progress(start, 0.08)?)));
                            if copy_flash.is_some() || trail.is_some() || moving_cursor.is_some() {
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
                                    .terminal.force_cursor_shape
                                    .then(|| visual_cursor_style(pane.cursor_defaults.0))
                                    .filter(|_| !pane.copy_input),
                                selection,
                                copy_flash,
                                trail,
                                moving_cursor,
                                vertical_offset: pane.grid_bounds().origin.y - pane.bounds.origin.y,
                                surface,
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
                        } else {
                            surface.paint_empty(bounds, window, cx);
                        }
                    },
                )
                .size_full(),
            )
            .child(input)
    }
}

pub(crate) fn open_pinned_window(
    socket: PathBuf,
    block: String,
    session: Option<String>,
    read_only: bool,
    remote: Option<Rc<RemoteHost>>,
    (worker, commands, updates): (Worker, mpsc::UnboundedSender<Command>, worker::PaneUpdates),
    cx: &mut App,
) -> Result<()> {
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
        crate::load_system_fonts_after_first_draw(window, cx);
        window.set_window_title(if read_only {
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
                read_only,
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
