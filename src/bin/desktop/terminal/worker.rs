use crate::terminal::copy_mode::CopyMode;
use crate::terminal::grid::{FindMarks, GridFrame, GridPoint, GridRenderer, MouseSelectionUnit};
use crate::workspace::workspace_worker::{MAX_PENDING_INPUTS, WorkspaceCommands};
use anyhow::{Context, Result};
use bytes::Bytes;
use futures_util::{FutureExt, StreamExt, future::Either, stream::FuturesOrdered};
use ghostty_vt::{
    Terminal,
    screen::{GridRef, Screen, TrackedGridRef},
    search::{Search, Status},
    selection::{SelectLineOptions, SelectWordBetweenOptions, Selection},
    terminal::{CursorStyle, Mode, Point, PointCoordinate, PointSpace, ScrollViewport},
};
use rex_api::Result as ApiResult;
use rex_api::connection::{Attachment, DataInterruption, Input, PaneControl, TerminalData};
use rex_client::terminal::{TerminalMirror, TerminalProgress};
use rex_commands::copy::CopyCommand;
use std::{
    cell::RefCell,
    path::PathBuf,
    pin::Pin,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time,
};

mod frame_schedule;
mod scrollback;
use frame_schedule::{FrameDemand, FrameDraw, FrameSchedule, FrameWake};
use scrollback::ScrollbackCompression;

pub enum Command {
    Visible(bool),
    Copy {
        command: CopyCommand,
        count: u32,
    },
    CopyCursorLink(oneshot::Sender<Result<Option<String>>>),
    SelectAll,
    BeginMouseSelection {
        start: GridPoint,
        unit: Option<MouseSelectionUnit>,
    },
    MoveMouseSelection {
        end: GridPoint,
        direction: isize,
        finished: bool,
    },
    EndMouseDrag,
    ClearSelection,
    CopyAll,
    Input {
        event: Input,
        reply: Option<oneshot::Sender<Result<()>>>,
        preview_resize: bool,
    },
    CursorDefaults {
        style: CursorStyle,
        blink: bool,
    },
    Scroll(isize),
    ScrollTo(usize),
    ScrollEdge {
        bottom: bool,
    },
    ScrollPixels {
        rows: isize,
        fraction: f32,
    },
    JumpPrompt {
        previous: bool,
    },
    Find(Option<String>),
    FindNext {
        previous: bool,
    },
    Close,
}

impl Command {
    fn is_layout_resize(&self) -> bool {
        matches!(
            self,
            Self::Input {
                event: Input::Resize { .. },
                reply: None,
                ..
            }
        )
    }
}

/// Only consecutive absolute positions or sizes can be collapsed. Relative
/// scrolls, typing and commands with receipts must keep their order.
async fn next_command(
    commands: &mut mpsc::UnboundedReceiver<Command>,
    buffered: &mut Option<Command>,
) -> Option<Command> {
    let mut command = match buffered.take() {
        Some(command) => command,
        None => commands.recv().await?,
    };
    let replaces: fn(&Command) -> bool = match &command {
        Command::ScrollTo(_) => |next| matches!(next, Command::ScrollTo(_)),
        cmd if cmd.is_layout_resize() => Command::is_layout_resize,
        _ => return Some(command),
    };
    while let Ok(next) = commands.try_recv() {
        if !replaces(&next) {
            *buffered = Some(next);
            break;
        }
        command = next;
    }
    Some(command)
}

pub enum Update {
    OwnershipReleased,
    CopyStopped(Option<String>),
    Clipboard(String),
    MouseClipboard(String),
    ProgramClipboard(String, std::time::Instant),
    ClipboardQuery(u8, std::time::Instant),
    Frame(GridFrame),
    Progress(Option<TerminalProgress>),
    Session(String),
    Status(Option<String>),
}

const SELECTION_SCROLL_INTERVAL: Duration = Duration::from_millis(40);

struct MouseSelection {
    anchor: TrackedGridRef,
    screen: Screen,
    unit: Option<MouseSelectionUnit>,
    end: GridPoint,
    direction: isize,
    scroll_at: Option<time::Instant>,
}

impl MouseSelection {
    fn new(term: &Terminal, start: GridPoint, unit: Option<MouseSelectionUnit>) -> Result<Self> {
        Ok(Self {
            anchor: term.track_grid_ref(Self::viewport_point(term, start)?)?,
            screen: term.active_screen()?,
            unit,
            end: start,
            direction: 0,
            scroll_at: None,
        })
    }

    fn viewport_point(term: &Terminal, cell: GridPoint) -> Result<Point> {
        Ok(Point::Viewport(PointCoordinate {
            x: cell.col.min(term.cols()?.saturating_sub(1)),
            y: u32::from(cell.row.min(term.rows()?.saturating_sub(1))),
        }))
    }

    fn update(&self, term: &Terminal) -> Result<()> {
        if self.screen != term.active_screen()? {
            return Ok(());
        }
        let Some(anchor) = self.anchor.snapshot(term)? else {
            return Ok(());
        };
        let end = term.grid_ref(Self::viewport_point(term, self.end)?)?;
        let coordinate = |cell| term.point_from_grid_ref(cell, PointSpace::Screen);
        let (Some(a), Some(b)) = (coordinate(&anchor)?, coordinate(&end)?) else {
            return Ok(());
        };
        let (a, b) = ((a.y, a.x), (b.y, b.x));
        let (start, end) = if a <= b { (anchor, end) } else { (end, anchor) };
        let range = if matches!(self.unit, Some(MouseSelectionUnit::Rectangle)) {
            if a == b {
                None
            } else {
                let point = |x, y| term.grid_ref(Point::Screen(PointCoordinate { x, y }));
                Some(Selection::new(
                    point(a.1.min(b.1), a.0.min(b.0))?,
                    point(a.1.max(b.1), a.0.max(b.0))?,
                    true,
                ))
            }
        } else if let Some(unit) = self.unit {
            let select = |cell: &GridRef<'_>, towards: &GridRef<'_>| {
                if matches!(unit, MouseSelectionUnit::Word) {
                    term.select_word_between(SelectWordBetweenOptions::new(
                        cell.clone(),
                        towards.clone(),
                    ))
                } else {
                    term.select_line(SelectLineOptions::new(cell.clone()))
                }
            };
            let first = select(&start, &end)?;
            if a == b {
                first
            } else {
                match (first, select(&end, &start)?) {
                    (Some(a), Some(b)) => Some(Selection::new(a.start(), b.end(), false)),
                    (a, b) => a.or(b),
                }
            }
        } else {
            (a != b).then(|| Selection::new(start, end, false))
        };
        term.set_selection(range.as_ref())?;
        Ok(())
    }

    fn scroll(&mut self, mirror: &mut TerminalMirror) -> Result<bool> {
        let term = mirror
            .terminal()
            .context("terminal missing after snapshot")?;
        let bar = term.scrollbar()?;
        let can_scroll = self.screen == Screen::Primary
            && term.active_screen()? == self.screen
            && self.anchor.has_value()
            && if self.direction < 0 {
                bar.offset > 0
            } else {
                bar.offset + bar.len < bar.total
            };
        if !can_scroll {
            self.scroll_at = None;
            return Ok(false);
        }
        self.end.row = if self.direction < 0 {
            0
        } else {
            term.rows()?.saturating_sub(1)
        };
        mirror.scroll_rows(self.direction);
        self.update(
            mirror
                .terminal()
                .context("terminal missing after scrolling")?,
        )?;
        self.scroll_at = Some(time::Instant::now() + SELECTION_SCROLL_INTERVAL);
        Ok(true)
    }
}

pub enum PaneTarget {
    Pinned {
        socket: PathBuf,
        session: Option<String>,
        block: String,
        startup: Option<rex_client::remote::reconnect::SshStartup>,
        remote: bool,
    },
    Workspace {
        connection: WorkspaceCommands,
        session: String,
        block: String,
    },
}

enum PaneConnection {
    Pinned {
        control: PaneControl,
        data: Box<TerminalData>,
    },
    Workspace {
        data: Box<TerminalData>,
        recovery: DataRecovery,
        connection: WorkspaceCommands,
        session: String,
        block: String,
    },
}

enum DataStep {
    Continue,
    FreshSnapshot,
    Closed,
}

#[derive(Default)]
struct DataRecovery {
    accepted: u64,
}

impl DataRecovery {
    fn accept(&mut self, bytes: usize) -> Result<()> {
        self.accepted = self
            .accepted
            .checked_add(bytes as u64)
            .context("terminal stream byte count overflow")?;
        Ok(())
    }

    async fn recover<D>(
        &mut self,
        data: &mut D,
        interruption: DataInterruption,
        closed: impl Future<Output = ()>,
        resume: impl AsyncFnOnce(&D, u64) -> ApiResult<D>,
        check_control: impl Future<Output = ApiResult<()>>,
        replace: impl Future<Output = ApiResult<D>>,
    ) -> Result<DataStep> {
        tokio::pin!(closed);
        if interruption == DataInterruption::Resume {
            match while_control_open(closed.as_mut(), resume(data, self.accepted)).await {
                Some(Ok(resumed)) => {
                    let Some(checked) = while_control_open(closed, check_control).await else {
                        return Ok(DataStep::Closed);
                    };
                    checked?;
                    *data = resumed;
                    return Ok(DataStep::Continue);
                }
                Some(Err(_)) => (),
                None => return Ok(DataStep::Closed),
            }
        }
        let Some(replacement) = while_control_open(closed, replace).await else {
            return Ok(DataStep::Closed);
        };
        *data = replacement?;
        self.accepted = 0;
        Ok(DataStep::FreshSnapshot)
    }
}

async fn while_control_open<T>(
    mut closed: Pin<&mut impl Future<Output = ()>>,
    operation: impl Future<Output = T>,
) -> Option<T> {
    let result = tokio::select! {
        biased;
        _ = &mut closed => return None,
        result = operation => result,
    };
    closed.now_or_never().is_none().then_some(result)
}

async fn retry_terminal_open<T>(mut open: impl AsyncFnMut() -> ApiResult<T>) -> ApiResult<T> {
    let mut delay = Duration::from_millis(100);
    loop {
        match open().await {
            Err(error) if error.can_retry_terminal_data() => {
                time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(1));
            }
            result => return result,
        }
    }
}

impl PaneConnection {
    async fn open(target: PaneTarget, updates: &async_channel::Sender<Update>) -> Result<Self> {
        Ok(match target {
            PaneTarget::Pinned {
                socket,
                session,
                block,
                startup,
                remote,
            } => {
                if let Some(startup) = startup {
                    rex_client::remote::reconnect::wait_ssh_start(startup, |detail| {
                        let _ = updates.try_send(Update::Status(Some(detail.to_owned())));
                    })
                    .await?;
                }
                let (control, data) = retry_terminal_open(async || {
                    Attachment::open_interactive_with_compression(
                        &socket,
                        session.as_deref(),
                        Some(&block),
                        remote,
                    )
                    .await
                })
                .await
                .with_context(|| format!("attaching through {}", socket.display()))?
                .into_pane();
                Self::Pinned {
                    control,
                    data: Box::new(data),
                }
            }
            PaneTarget::Workspace {
                connection,
                session,
                block,
            } => {
                let data = retry_terminal_open(async || {
                    connection
                        .open_terminal(session.clone(), block.clone())
                        .await
                })
                .await?;
                Self::Workspace {
                    data: Box::new(data),
                    recovery: DataRecovery::default(),
                    connection,
                    session,
                    block,
                }
            }
        })
    }

    fn channel_nonce(&self) -> u64 {
        match self {
            Self::Pinned { data, .. } | Self::Workspace { data, .. } => data.channel_nonce(),
        }
    }
    async fn next_chunk(&mut self) -> ApiResult<Option<Bytes>> {
        match self {
            Self::Pinned { control, data } => {
                tokio::select! {
                    chunk = data.next_payload() => chunk,
                    closed = control.wait_for_close() => closed.map(|()| None),
                }
            }
            Self::Workspace {
                data, connection, ..
            } => tokio::select! {
                biased;
                _ = connection.closed() => Ok(None),
                chunk = data.next_payload() => chunk,
            },
        }
    }

    async fn accept_chunk(
        &mut self,
        chunk: ApiResult<Option<Bytes>>,
        mirror: &mut TerminalMirror,
    ) -> Result<DataStep> {
        match chunk {
            Ok(Some(bytes)) => {
                mirror.push(&bytes)?;
                if let Self::Workspace { recovery, .. } = self {
                    recovery.accept(bytes.len())?;
                }
                Ok(DataStep::Continue)
            }
            Ok(None) => Ok(DataStep::Closed),
            Err(error) => {
                let Self::Workspace {
                    data,
                    recovery,
                    connection,
                    session,
                    block,
                } = self
                else {
                    return Err(error.into());
                };
                let Some(interruption) = error.data_interruption() else {
                    return Err(error.into());
                };
                recovery
                    .recover(
                        data.as_mut(),
                        interruption,
                        connection.closed(),
                        TerminalData::resume,
                        connection.check_control(),
                        retry_terminal_open(async || {
                            connection.replace_terminal(session, block).await
                        }),
                    )
                    .await
            }
        }
    }

    async fn read_snapshot(&mut self, mirror: &mut TerminalMirror) -> Result<bool> {
        time::timeout(Duration::from_secs(30), async {
            while !mirror.is_ready() {
                let chunk = self.next_chunk().await;
                match self.accept_chunk(chunk, mirror).await? {
                    DataStep::Continue => (),
                    DataStep::FreshSnapshot => *mirror = TerminalMirror::new(self.channel_nonce()),
                    DataStep::Closed => return Ok(false),
                }
            }
            Ok(true)
        })
        .await
        .context("timed out waiting for terminal snapshot")?
    }
    async fn begin_input(
        &mut self,
        event: Input,
    ) -> ApiResult<impl Future<Output = ApiResult<()>> + use<>> {
        match self {
            Self::Pinned { control, .. } => Ok(Either::Left(control.begin_input(event).await?)),
            Self::Workspace {
                connection,
                session,
                block,
                ..
            } => Ok(Either::Right(
                connection.terminal_input(session, block, event),
            )),
        }
    }
    #[cfg(test)]
    async fn input(&mut self, event: Input) -> ApiResult<()> {
        self.begin_input(event).await?.await
    }
    async fn close(&mut self) -> ApiResult<()> {
        match self {
            Self::Pinned { control, data } => {
                let closed = data.close().await;
                closed.and(control.close().await)
            }
            Self::Workspace {
                data,
                connection,
                session,
                block,
                ..
            } => {
                let closed = data.close().await;
                let released = connection.release_terminal(session, block).await;
                closed.and(released)
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct OutputWatch(AtomicU8);

impl OutputWatch {
    const VISIBLE: u8 = 0;
    const HIDDEN: u8 = 1;
    const UNSEEN: u8 = 2;

    pub(crate) fn set_visible(&self, visible: bool) {
        self.0.store(
            if visible { Self::VISIBLE } else { Self::HIDDEN },
            Ordering::Relaxed,
        );
    }

    fn received_output(&self) {
        if self.0.load(Ordering::Relaxed) == Self::HIDDEN {
            let _ = self.0.compare_exchange(
                Self::HIDDEN,
                Self::UNSEEN,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    }

    pub(crate) fn is_unseen(&self) -> bool {
        self.0.load(Ordering::Relaxed) == Self::UNSEEN
    }
}

pub(crate) struct PaneUpdates {
    receiver: async_channel::Receiver<Update>,
    consumed: std::sync::Arc<tokio::sync::Notify>,
    progress: watch::Receiver<Option<TerminalProgress>>,
    pub(crate) output_watch: Arc<OutputWatch>,
}

impl PaneUpdates {
    #[cfg(test)]
    pub(crate) fn is_full(&self) -> bool {
        self.receiver.is_full()
    }

    pub(crate) async fn recv(&mut self) -> Result<Update, async_channel::RecvError> {
        let update = tokio::select! {
            Ok(()) = self.progress.changed() => {
                return Ok(Update::Progress(*self.progress.borrow_and_update()));
            }
            update = self.receiver.recv() => update,
        };
        let update = match update {
            Ok(update) => update,
            Err(error) => {
                self.progress.changed().await.map_err(|_| error)?;
                return Ok(Update::Progress(*self.progress.borrow_and_update()));
            }
        };
        self.consumed.notify_one();
        Ok(update)
    }
}

pub struct Worker {
    commands: mpsc::UnboundedSender<Command>,
    stop: Option<oneshot::Sender<()>>,
    output: async_channel::Receiver<Update>,
    finished: std::sync::mpsc::Receiver<()>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

struct WorkerCompletion(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl Drop for WorkerCompletion {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Release);
    }
}

impl Worker {
    pub fn start(
        target: PaneTarget,
        read_only: bool,
    ) -> Result<(Self, mpsc::UnboundedSender<Command>, PaneUpdates)> {
        let (commands, mut inputs) = mpsc::unbounded_channel();
        let (updates, output) = async_channel::bounded(1);
        let (progress, latest_progress) = watch::channel(None);
        let consumed = std::sync::Arc::new(tokio::sync::Notify::new());
        let during_follow = consumed.clone();
        let output_watch = Arc::new(OutputWatch::default());
        let worker_watch = output_watch.clone();
        let (stop, mut stopping) = oneshot::channel();
        let (complete, finished) = std::sync::mpsc::sync_channel(1);
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let completion = WorkerCompletion(done.clone());
        let workspace = match &target {
            PaneTarget::Workspace { connection, .. } => Some(connection.clone()),
            PaneTarget::Pinned { .. } => None,
        };
        crate::platform::runtime::on_terminal_thread(Box::new(move || {
            tokio::task::spawn_local(async move {
                let _completion = completion;
                let run = async {
                    let mut attachment = tokio::select! {
                        _ = &mut stopping => return Ok(()),
                        a = PaneConnection::open(target, &updates) => a?,
                    };
                    let result = {
                        let mut handling = Box::pin(follow(
                            &mut attachment,
                            &mut inputs,
                            &updates,
                            &during_follow,
                            &progress,
                            &worker_watch,
                            read_only,
                        ));
                        tokio::select! {
                            // Even if the input drain times out, close must release the workspace stream.
                            _ = &mut stopping => time::timeout(Duration::from_secs(2), handling)
                                .await.context("timed out detaching from Rex").flatten(),
                            result = &mut handling => result,
                        }
                    };
                    progress.send_if_modified(|value| value.take().is_some());
                    let closed = attachment.close().await;
                    result.and(closed.map_err(Into::into))
                }
                .await;
                if let Err(error) = run
                    && !updates.is_closed()
                    && !workspace.as_ref().is_some_and(WorkspaceCommands::is_closed)
                {
                    let message = format!("{error:#}");
                    eprintln!("rexorz: {message}");
                    let _ = updates.send(Update::Status(Some(message))).await;
                }
                let _ = complete.send(());
            });
        }))?;
        Ok((
            Self {
                commands: commands.clone(),
                stop: Some(stop),
                output: output.clone(),
                finished,
                done,
            },
            commands,
            PaneUpdates {
                receiver: output,
                consumed,
                progress: latest_progress,
                output_watch,
            },
        ))
    }

    pub fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            self.output.close();
            let _ = self.commands.send(Command::Close);
            let _ = stop.send(());
        }
    }

    pub fn is_finished(&self) -> bool {
        self.done.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn close(mut self) -> Result<()> {
        self.shutdown();
        self.finished
            .recv()
            .context("terminal worker stopped unexpectedly")
    }
}

struct ResizePreview {
    snapshot: ghostty_vt::alloc::Bytes,
    renderer: GridRenderer,
}

/// Capture speculative geometry from a private VT. The authoritative VT and
/// its scrollback still belong to the server which owns this size claim.
fn resize_preview(
    live: &Terminal,
    source: &mut Option<ResizePreview>,
    cols: u16,
    rows: u16,
    cell_width: u32,
    cell_height: u32,
) -> Result<GridFrame> {
    // Reflow each drag size from the same original. Reflowing the previous
    // preview would accumulate wrapping and lost rows over a drag.
    let preview = match source {
        Some(preview) => preview,
        empty => empty.insert(ResizePreview {
            snapshot: ghostty_vt::snapshot::encode(live)?,
            renderer: GridRenderer::new()?,
        }),
    };
    let mut local = ghostty_vt::snapshot::Decoder::from_slice(&preview.snapshot).decode()?;
    local.resize(cols, rows, cell_width, cell_height)?;
    preview.renderer.clear_cache();
    preview.renderer.capture(&local)
}

struct FrameCapture {
    renderer: GridRenderer,
    schedule: FrameSchedule,
    completed: Option<Result<GridFrame>>,
}

impl FrameCapture {
    fn attach(mirror: &mut TerminalMirror, next_frame: time::Instant) -> Result<Rc<RefCell<Self>>> {
        let terminal = mirror
            .terminal()
            .context("terminal missing after snapshot")?;
        let capture = Rc::new(RefCell::new(Self {
            renderer: GridRenderer::new()?,
            schedule: FrameSchedule::new(
                next_frame,
                time::Instant::now(),
                terminal.mode(Mode::SYNC_OUTPUT)?,
            ),
            completed: None,
        }));
        let watch = capture.clone();
        mirror.watch_render_holds(Box::new(move |terminal, held| {
            let mut capture = watch.borrow_mut();
            if capture.schedule.hold_changed(held, time::Instant::now()) {
                // The next redraw can start in this chunk, so capture before its bytes are applied.
                capture.completed = Some(capture.renderer.capture(terminal));
            }
        }))?;
        Ok(capture)
    }
}

async fn read_pane_snapshot(
    attachment: &mut PaneConnection,
    mirror: &mut TerminalMirror,
    output: &async_channel::Sender<Update>,
    progress: &watch::Sender<Option<TerminalProgress>>,
) -> Result<bool> {
    if !attachment.read_snapshot(mirror).await? {
        let _ = output
            .send(Update::Status(Some("Terminal closed".into())))
            .await;
        return Ok(false);
    }
    if let Some(value) = mirror.progress() {
        progress.send_replace(Some(value));
    }
    Ok(true)
}

async fn follow(
    attachment: &mut PaneConnection,
    commands: &mut mpsc::UnboundedReceiver<Command>,
    output: &async_channel::Sender<Update>,
    frame_consumed: &tokio::sync::Notify,
    progress: &watch::Sender<Option<TerminalProgress>>,
    output_watch: &OutputWatch,
    read_only: bool,
) -> Result<()> {
    if let PaneConnection::Pinned { control, .. } = &*attachment {
        output
            .send(Update::Session(control.session_id.clone()))
            .await?;
    }
    let mut mirror = TerminalMirror::new(attachment.channel_nonce());
    if !read_pane_snapshot(attachment, &mut mirror, output, progress).await? {
        return Ok(());
    }

    static SNAPSHOT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    crate::platform::perf_trace::first("t_first_terminal_snapshot", &SNAPSHOT);
    if let PaneConnection::Workspace { connection, .. } = &*attachment {
        connection.received_snapshot();
    }
    let animation_clock = time::Instant::now();
    mirror.take_clipboard_query();
    let mut frames = FrameCapture::attach(&mut mirror, animation_clock)?;
    let mut search: Option<Search> = None;
    let mut cursor_defaults = None;
    let mut dirty = true;
    let mut visible = true;
    let mut release_at = None;
    let mut copy: Option<CopyMode> = None;
    let mut mouse_selection: Option<MouseSelection> = None;
    let mut compression = ScrollbackCompression::default();

    let mut rejected = false;
    let mut scrolled = false;
    let mut scroll_fraction = 0_f32;
    let mut pending_preview = None;
    let mut preview_source = None;
    let mut preview_until: Option<(u16, u16, time::Instant)> = None;
    let terminal = mirror
        .terminal()
        .context("terminal missing after snapshot")?;
    let mut grid_size = (terminal.cols()?, terminal.rows()?);
    let mut resize_redraw = None;
    let mut image_frame_due: Option<time::Instant> = None;
    let (events, clipboard_session, clipboard_block) = match &*attachment {
        PaneConnection::Pinned { control, .. } => (
            control.clipboard_events(),
            control.session_id.clone(),
            control.block_id().to_owned(),
        ),
        PaneConnection::Workspace {
            connection,
            session,
            block,
            ..
        } => (
            connection.clipboard_events(),
            session.clone(),
            block.clone(),
        ),
    };
    let mut writes = (!read_only).then(|| events.subscribe());
    let mut clipboard_read = futures_util::future::Fuse::terminated();
    let mut input_replies = FuturesOrdered::new();
    let mut closing = false;
    let mut data_closed = false;
    let mut buffered_command = None;
    loop {
        if closing && input_replies.is_empty() {
            return Ok(());
        }
        let frame_wake = {
            let frames = frames.borrow();
            let preview_due = preview_until
                .filter(|&(cols, rows, _)| copy.is_none() && grid_size != (cols, rows))
                .map(|(_, _, deadline)| deadline);
            frames.schedule.wake(FrameDemand {
                visible,
                slot_available: !output.is_full(),
                redraw: dirty || preview_until.is_some(),
                copy_mode: copy.is_some(),
                completed: frames.completed.is_some(),
                animation_due: image_frame_due,
                resize_due: resize_redraw.max(preview_due),
            })
        };
        let draw_at = match frame_wake {
            FrameWake::DrawAt(deadline) => Some(deadline),
            FrameWake::Idle | FrameWake::WaitForSlot => None,
        };
        compression.observe(
            mirror
                .terminal()
                .context("terminal missing after snapshot")?,
        );
        let compress_at = compression.deadline();
        let selection_scroll_at = mouse_selection.as_ref().and_then(|drag| drag.scroll_at);
        tokio::select! {
            _ = time::sleep_until(compress_at.unwrap_or(animation_clock)), if !closing && compress_at.is_some() => {
                compression.step(mirror.terminal_mut().context("terminal missing after snapshot")?);
            }
            _ = time::sleep_until(release_at.unwrap_or(animation_clock)), if release_at.is_some() => {
                release_at = None;
                if let PaneConnection::Workspace { connection, session, block, .. } = &*attachment {
                    connection.disown_terminal(session, block)?;
                    output.send(Update::OwnershipReleased).await?;
                }
            }
            _ = time::sleep_until(selection_scroll_at.unwrap_or(animation_clock)), if !closing && visible && selection_scroll_at.is_some() => {
                if let Some(drag) = &mut mouse_selection
                    && drag.scroll(&mut mirror)?
                {
                    compression.history_accessed();
                    scrolled = true;
                    scroll_fraction = 0.;
                    dirty = true;
                }
            }
            write = async {
                match &mut writes {
                    Some(writes) => writes.recv().await,
                    None => std::future::pending().await,
                }
            }, if writes.is_some() => {
                match write {
                    Ok(write) if visible && write.session == clipboard_session && write.block == clipboard_block => {
                        // A newer write from this pane supersedes an unfinished transfer.
                        clipboard_read = events.read(write).boxed().fuse();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => writes = None,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        clipboard_read = futures_util::future::Fuse::terminated();
                    }
                    Ok(_) => (),
                }
            }
            result = &mut clipboard_read => {
                if visible && let Some((text, received)) = result {
                    output.send(Update::ProgramClipboard(text, received)).await?;
                }
            }
            _ = frame_consumed.notified(), if frame_wake == FrameWake::WaitForSlot => {}
            _ = time::sleep_until(draw_at.unwrap_or(animation_clock)), if draw_at.is_some() => {
                resize_redraw = None;
                let now = time::Instant::now();
                let draw = frames.borrow_mut().schedule.begin_draw(now, copy.is_some());
                if draw == (FrameDraw::Current { expire_hold: true }) {
                    mirror.expire_synchronized_output()?;
                }
                if preview_until.take().is_some() {
                    preview_source = None;
                    dirty = true;
                }
                if output.is_closed() {
                    dirty = false;
                } else {
                    if let Some(copy)=copy.as_mut() {
                        pending_preview = None;
                        frames.borrow_mut().completed = None;
                        let live = mirror.terminal_mut().context("terminal missing after snapshot")?;
                        let frame = copy.capture(live, &mut frames.borrow_mut().renderer)?;
                        output.send(Update::Frame(frame)).await?;
                        dirty=false;
                        continue;
                    }
                    let completed = frames.borrow_mut().completed.take();
                    if draw == FrameDraw::Completed {
                        if let Some(frame) = completed {
                            output.send(Update::Frame(frame?)).await?;
                        }
                        continue;
                    }
                    let elapsed_ms = animation_clock.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
                    image_frame_due = mirror.tick_kitty_animations(elapsed_ms)?
                        .and_then(|due| animation_clock.checked_add(Duration::from_millis(due)));
                    let terminal = mirror.terminal().context("terminal missing after snapshot")?;
                    if let Some((cols, rows, cell_width, cell_height)) = pending_preview.take()
                        && (cols != terminal.cols()? || rows != terminal.rows()?)
                        && terminal.active_screen()? != Screen::Alternate
                        && let Ok(preview) = resize_preview(terminal, &mut preview_source, cols, rows, cell_width, cell_height)
                    {
                        output.send(Update::Frame(preview)).await?;
                        preview_until = Some((cols, rows, time::Instant::now() + Duration::from_millis(250)));
                        continue;
                    }
                    preview_source = None;
                    let (marks, pending) = match search.as_mut() {
                        Some(search) => advance_find(search, terminal)?,
                        None => (FindMarks::default(), false),
                    };
                    let mut frame = frames.borrow_mut().renderer.capture(terminal)?;
                    if scroll_fraction != 0. {
                        let bar = frame.scrollbar;
                        let direction = if scroll_fraction < 0. { -1 } else { 1 };
                        if (direction < 0 && bar.offset > 0) || (direction > 0 && bar.offset+bar.len < bar.total) {
                            mirror.scroll_rows(direction);
                            let terminal = mirror.terminal().context("terminal missing after scrolling")?;
                            let row = frames.borrow_mut().renderer.capture_scroll_edge(terminal, direction)?;
                            mirror.scroll_rows(-direction);
                            frame.add_scroll_edge(row, scroll_fraction);
                        }
                    }
                    frame.find = marks;
                    output.send(Update::Frame(frame)).await?;
                    dirty = pending;
                }
            }
            chunk = attachment.next_chunk(), if !data_closed => {
                preview_source = None;
                if matches!(&chunk, Ok(Some(bytes)) if !bytes.is_empty()) {
                    preserve_copy(&mut copy, &mirror, output).await?;
                }
                {
                    let mut frames = frames.borrow_mut();
                    let completed = frames.completed.is_some();
                    frames.schedule.before_chunk(
                        dirty,
                        visible && copy.is_none() && search.is_none() && scroll_fraction == 0.,
                        completed,
                        (!output.is_full()).then(time::Instant::now),
                    );
                }
                let previous = mirror.progress();
                let output_revision = mirror.output_revision();
                match attachment.accept_chunk(chunk, &mut mirror).await? {
                    DataStep::Continue => {
                        if let Some(target) = mirror.take_clipboard_query()
                            && visible && !read_only && mirror.exit_code().is_none()
                        {
                            output.send(Update::ClipboardQuery(target, std::time::Instant::now())).await?;
                        }
                        if mirror.output_revision() != output_revision {
                            output_watch.received_output();
                        }
                        if mirror.progress() != previous {
                            progress.send_replace(mirror.progress());
                        }
                        let terminal = mirror.terminal().context("terminal missing after snapshot")?;
                        let size = (terminal.cols()?, terminal.rows()?);
                        if size != grid_size && visible && copy.is_none()
                            && terminal.active_screen()? == Screen::Alternate
                        {
                            // Resize metadata can arrive before the program's SIGWINCH
                            // repaint. Keep the previous frame through that short gap.
                            resize_redraw.get_or_insert_with(|| time::Instant::now() + Duration::from_millis(18));
                        } else {
                            resize_redraw = None;
                        }
                        grid_size = size;
                    },
                    DataStep::FreshSnapshot => {
                        if previous.is_some() {
                            progress.send_replace(None);
                        }
                        if copy.take().is_some() || mirror.terminal().is_some_and(|t|t.selection().ok().flatten().is_some()) {
                            output.send(Update::CopyStopped(None)).await?;
                        }
                        mouse_selection = None;
                        mirror = TerminalMirror::new(attachment.channel_nonce());
                        if !read_pane_snapshot(attachment, &mut mirror, output, progress).await? {
                            return Ok(());
                        }
                        if let Some((style, blink)) = cursor_defaults {
                            mirror.set_cursor_defaults(style, blink)?;
                        }
                        let next_frame = frames.borrow().schedule.next_frame();
                        mirror.take_clipboard_query();
                        frames = FrameCapture::attach(&mut mirror, next_frame)?;
                        compression = ScrollbackCompression::default();
                        let terminal = mirror.terminal().context("terminal missing after snapshot")?;
                        if let Some(active) = &mut search {
                            let mut next = Search::new(terminal)?;
                            next.set_needle(terminal, active.needle()?)?;
                            *active = next;
                        }
                        grid_size = (terminal.cols()?, terminal.rows()?);
                        resize_redraw = None;
                        image_frame_due = None;
                        scrolled = search.is_some();
                        scroll_fraction = 0.;
                    }
                    DataStep::Closed => {
                        if previous.is_some() {
                            progress.send_replace(None);
                        }
                        // The final bytes can arrive just before a clean close.
                        if dirty && !output.is_closed() {
                            let terminal = mirror.terminal().context("terminal missing after snapshot")?;
                            let frame = frames.borrow_mut().renderer.capture(terminal)?;
                            output.send(Update::Frame(frame)).await?;
                        }
                        let _ = output.send(Update::Status(Some("Terminal closed".into()))).await;
                        // A key that exits the shell can close the data stream before
                        // its control receipt arrives. Finish those receipts once.
                        data_closed = true;
                        closing = true;
                        dirty = false;
                        preview_until = None;
                        continue;
                    }
                }
                let terminal = mirror.terminal().context("terminal missing after snapshot")?;
                // Resizing can clear the mode without a VT end marker.
                frames.borrow_mut().schedule.end_chunk(terminal.mode(Mode::SYNC_OUTPUT)?);
                dirty |= copy.is_none();
                if !visible {
                    tokio::task::yield_now().await;
                }
            }
            Some(result) = input_replies.next(), if !input_replies.is_empty() => {
                let result: ApiResult<()> = result;
                match result {
                    Ok(()) if rejected && !data_closed => {
                        rejected = false;
                        let _ = output.send(Update::Status(None)).await;
                    }
                    Ok(()) => (),
                    Err(error) if error.rejection().is_some() => {
                        rejected = true;
                        let _ = output.send(Update::Status(Some(error.to_string()))).await;
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            command = next_command(commands, &mut buffered_command), if !closing && input_replies.len() < MAX_PENDING_INPUTS => {
                if !command.as_ref().is_some_and(Command::is_layout_resize) {
                    preview_source = None;
                }
                match command {
                Some(Command::Visible(value)) => {
                    visible = value;
                    if !visible {
                        mouse_selection = None;
                        clipboard_read = futures_util::future::Fuse::terminated();
                    }
                    // A quick visit to another tab shouldn't release and immediately reclaim
                    // size/theme on the remote PTY. Frames stop as soon as it leaves view.
                    release_at = (!visible && !read_only).then(|| time::Instant::now() + Duration::from_millis(250));
                }
                Some(Command::SelectAll) => {
                    mouse_selection = None;
                    preserve_copy(&mut copy, &mirror, output).await?;
                    let term=mirror.terminal().context("terminal missing after snapshot")?;
                    if let Err(error)=crate::terminal::copy_mode::select_all(term){
                        output.send(Update::CopyStopped(Some(error.to_string()))).await?;
                    }
                    dirty=true;
                }
                Some(Command::BeginMouseSelection { start, unit }) => {
                    preserve_copy(&mut copy, &mirror, output).await?;
                    let term = mirror.terminal().context("terminal missing after snapshot")?;
                    let drag = MouseSelection::new(term, start, unit)?;
                    drag.update(term)?;
                    mouse_selection = Some(drag);
                    dirty = true;
                }
                Some(Command::MoveMouseSelection { end, direction, finished }) => {
                    let Some(drag) = &mut mouse_selection else { continue; };
                    let term = mirror.terminal().context("terminal missing after snapshot")?;
                    if drag.screen != term.active_screen()? || !drag.anchor.has_value() {
                        mouse_selection = None;
                        continue;
                    }
                    drag.end = end;
                    drag.direction = direction;
                    drag.scroll_at = (direction != 0).then(|| {
                        drag.scroll_at.unwrap_or_else(|| time::Instant::now() + SELECTION_SCROLL_INTERVAL)
                    });
                    drag.update(term)?;
                    if finished {
                        mouse_selection = None;
                        if let Some(text) = crate::terminal::copy_mode::copy_selected(term)? {
                            output.send(Update::MouseClipboard(text)).await?;
                        }
                    }
                    dirty = true;
                }
                Some(Command::EndMouseDrag) => mouse_selection = None,
                Some(Command::ClearSelection) => {
                    mouse_selection = None;
                    preserve_copy(&mut copy, &mirror, output).await?;
                    if let Some(term)=mirror.terminal() {term.set_selection(None)?;}
                    dirty=true;
                }
                Some(Command::CopyAll)=>{
                    compression.history_accessed();
                    let term=mirror.terminal().context("terminal missing after snapshot")?;
                    match crate::terminal::copy_mode::copy_selected(term) {
                        Ok(Some(text))=>output.send(Update::Clipboard(text)).await?,
                        Ok(None)=>(),
                        Err(error)=>output.send(Update::CopyStopped(Some(error.to_string()))).await?,
                    }
                }
                Some(Command::Copy { command, count }) => {
                    compression.history_accessed();
                    let live = mirror.terminal().context("terminal missing after snapshot")?;
                    let result = tokio::select! {
                        _ = output.closed(), if matches!(command, CopyCommand::Search { .. }) => continue,
                        result = CopyMode::dispatch(&mut copy, live, command, count) => result,
                    };
                    match result {
                        Ok(Some(text)) => output.send(Update::Clipboard(text)).await?,
                        Ok(None) => (),
                        Err(error) => {
                            copy = None;
                            output.send(Update::CopyStopped(Some(format!("{error:#}")))).await?;
                        }
                    }
                    dirty = true;
                }
                Some(Command::CopyCursorLink(reply)) => {
                    compression.history_accessed();
                    let live = mirror.terminal().context("terminal missing after snapshot")?;
                    let result = copy.as_ref().map_or(Ok(None), |mode| mode.link_at_cursor(live));
                    let _ = reply.send(result);
                }
                Some(Command::Scroll(_) | Command::ScrollTo(_) | Command::ScrollEdge { .. } | Command::ScrollPixels { .. } | Command::JumpPrompt { .. }) if copy.is_some()=>(),
                Some(Command::ScrollPixels {rows, fraction}) => {
                    if rows != 0 { mirror.scroll_rows(rows); }
                    scroll_fraction = fraction;
                    scrolled = true;
                    dirty = true;
                }
                Some(Command::Input { event, reply, preview_resize }) => {
                    if read_only || (matches!(&event, Input::ClipboardReply { .. }) && (mirror.exit_code().is_some() || !visible)) || (copy.is_some() && matches!(&event,
                        Input::Key(_) | Input::DirectKey(_) | Input::KeySequence{..} | Input::Mouse(_) | Input::Wheel(_) | Input::Paste(_))) {
                        if let Some(reply) = reply {
                            let _ = reply.send(Err(anyhow::anyhow!("Terminal input is unavailable")));
                        }
                        continue;
                    }
                    if let Input::Resize { cols, rows, cell_width_px, cell_height_px } = &event {
                        // The PTY request leaves first. Only reflow speculatively if its
                        // size is still missing when a new frame can actually be shown.
                        dirty |= preview_until.take().is_some() || preview_resize;
                        pending_preview = (preview_resize && copy.is_none())
                            .then_some((*cols, *rows, *cell_width_px, *cell_height_px));
                    }
                    let return_to_live = scrolled && (matches!(&event, Input::Paste(_))
                        || matches!(&event, Input::Key(key) | Input::DirectKey(key) | Input::KeySequence { key, .. } if key.action != rex_api::connection::KeyAction::Release));
                    let taking = matches!(&event, Input::TakeOwnership);
                    let sent = attachment.begin_input(event).await;
                    if sent.is_ok() && return_to_live {
                        mirror.scroll_to_bottom();
                        scrolled = false;
                        scroll_fraction = 0.;
                        dirty = true;
                    }
                    input_replies.push_back(async move {
                        let result = match sent {
                            Ok(receipt) => receipt.await,
                            Err(error) => Err(error),
                        };
                        // A server without ownership has no size to take, and input still works.
                        let result = match result {
                            Err(error) if taking && error.rejection().is_some() => Ok(()),
                            result => result,
                        };
                        if let Some(reply) = reply {
                            let _ = reply.send(result.as_ref().map(|_| ()).map_err(|error| anyhow::anyhow!("{error:#}")));
                        }
                        result
                    });
                }
                Some(Command::CursorDefaults { style, blink }) => {
                    preserve_copy(&mut copy, &mirror, output).await?;
                    mirror.set_cursor_defaults(style, blink)?;
                    cursor_defaults = Some((style, blink));
                    dirty = true;
                }
                Some(Command::Scroll(delta)) => {
                    scroll_fraction = 0.;
                    mirror.scroll_rows(delta);
                    scrolled = true;
                    dirty = true;
                }
                Some(Command::ScrollTo(row)) => {
                    if let Some(terminal) = mirror.terminal_mut()
                        && terminal.active_screen()? != Screen::Alternate
                    {
                        compression.history_accessed();
                        terminal.scroll_viewport(ScrollViewport::Row(row));
                        scroll_fraction = 0.;
                        scrolled = !terminal.is_viewport_active()?;
                        dirty = true;
                    }
                }
                Some(Command::ScrollEdge { bottom }) => {
                    scroll_fraction = 0.;
                    if bottom {
                        mirror.scroll_to_bottom();
                    } else {
                        compression.history_accessed();
                        mirror.scroll_to_top();
                    }
                    scrolled = !bottom;
                    dirty = true;
                }
                Some(Command::JumpPrompt { previous }) => {
                    compression.history_accessed();
                    scroll_fraction = 0.;
                    if mirror.jump_prompt(previous)? {
                        scrolled = !mirror.terminal().context("terminal missing after snapshot")?.is_viewport_active()?;
                        dirty = true;
                    }
                }
                Some(Command::Find(query)) => {
                    scroll_fraction = 0.;
                    if let Some(text) = query.filter(|s| !s.is_empty()) {
                        let terminal = mirror.terminal().context("terminal missing after snapshot")?;
                        let mut next = Search::new(terminal)?;
                        next.set_needle(terminal, Some(&text))?;
                        search = Some(next);
                        scrolled = true;
                    } else {
                        search = None;
                    }
                    dirty = true;
                }
                Some(Command::FindNext { previous }) => {
                    if let Some(search) = &mut search {
                        let terminal = mirror.terminal().context("terminal missing after snapshot")?;
                        if previous { search.select_prev(terminal)?; } else { search.select_next(terminal)?; }
                        scrolled = true;
                        dirty = true;
                    }
                }
                Some(Command::Close) | None => closing = true,
                }
            }
        }
    }
}

async fn preserve_copy(
    copy: &mut Option<CopyMode>,
    mirror: &TerminalMirror,
    output: &async_channel::Sender<Update>,
) -> Result<()> {
    if let Some(mode) = copy
        && let Err(error) = mode.freeze(
            mirror
                .terminal()
                .context("terminal missing after snapshot")?,
        )
    {
        *copy = None;
        output
            .send(Update::CopyStopped(Some(error.to_string())))
            .await?;
    }
    Ok(())
}

pub(super) fn search_slice(search: &mut Search, terminal: &Terminal) -> Result<bool> {
    let deadline = time::Instant::now() + Duration::from_millis(3);
    loop {
        match search.status()? {
            Status::Complete => return Ok(true),
            Status::Running => {
                search.tick()?;
            }
            Status::FeedRequired => search.feed(terminal)?,
        }
        if time::Instant::now() >= deadline {
            return Ok(false);
        }
    }
}

fn advance_find(search: &mut Search, terminal: &Terminal) -> Result<(FindMarks, bool)> {
    search.feed(terminal)?;
    search_slice(search, terminal)?;
    let count = search.total_matches()?;
    if count > 0 && search.selected_index()?.is_none() {
        search.select_next(terminal)?;
        search.feed(terminal)?;
    }
    let to_viewport = |selection: Selection<'_>| -> Result<Option<(GridPoint, GridPoint)>> {
        let Some(start) = terminal.point_from_grid_ref(&selection.start(), PointSpace::Viewport)?
        else {
            return Ok(None);
        };
        let Some(end) = terminal.point_from_grid_ref(&selection.end(), PointSpace::Viewport)?
        else {
            return Ok(None);
        };
        Ok(Some((
            GridPoint {
                row: start.y.try_into()?,
                col: start.x,
            },
            GridPoint {
                row: end.y.try_into()?,
                col: end.x,
            },
        )))
    };
    let mut visible = Vec::new();
    for selection in search.viewport_matches(terminal)? {
        if let Some(range) = to_viewport(selection)? {
            visible.push(range);
        }
    }
    visible.sort_unstable();
    let selected = search
        .selected_match(terminal)?
        .map(to_viewport)
        .transpose()?
        .flatten();
    Ok((
        FindMarks {
            count,
            visible: visible.into(),
            selected,
        },
        search.status()? != Status::Complete,
    ))
}

#[cfg(test)]
#[path = "../../../../tests/desktop/data_resume.rs"]
mod data_resume;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, future::pending};

    #[test]
    fn rectangular_drag_orders_rows_and_columns_independently() -> Result<()> {
        let mut term = Terminal::new(ghostty_vt::terminal::Options {
            cols: 10,
            rows: 4,
            ..Default::default()
        })?;
        term.vt_write(b"LabcR\r\nLdefR\r\nLghiR");
        for (row, col) in [(0, 1), (0, 3), (2, 1), (2, 3)] {
            let mut drag = MouseSelection::new(
                &term,
                GridPoint { row, col },
                Some(MouseSelectionUnit::Rectangle),
            )?;
            drag.update(&term)?;
            assert!(term.selection()?.is_none());
            drag.end = GridPoint {
                row: 2 - row,
                col: 4 - col,
            };
            drag.update(&term)?;
            assert_eq!(
                crate::terminal::copy_mode::copy_selected(&term)?.as_deref(),
                Some("abc\ndef\nghi")
            );
        }
        Ok(())
    }

    #[test]
    fn captures_ghostty_grid_before_the_next_synchronized_redraw() -> Result<()> {
        let mut mirror = TerminalMirror::new(42);
        mirror.push(include_bytes!(
            "../../../../tests/fixtures/rex-2506.ghostsnp"
        ))?;
        mirror.push(b"m\x1b[2J\x1b[H\x1b[?2026hFIRST")?;
        let now = time::Instant::now();
        let frames = FrameCapture::attach(&mut mirror, now)?;
        frames
            .borrow_mut()
            .schedule
            .before_chunk(true, true, false, Some(now));

        mirror.push(b"\x1b[?2026l\x1b[?2026h\x1b[HSECOND")?;

        let completed = frames
            .borrow_mut()
            .completed
            .take()
            .context("Missing frame")??;
        let row = completed
            .accessibility_rows(None)
            .next()
            .context("Missing row")?;
        assert_eq!(row.text.trim_end(), "FIRST");
        assert!(mirror.viewport()?.starts_with("SECOND"));
        Ok(())
    }

    #[tokio::test]
    async fn data_recovery_resumes_at_the_accepted_offset() -> Result<()> {
        let mut recovery = DataRecovery::default();
        recovery.accept(4096)?;
        recovery.accept(37)?;
        let mut stream = "original";
        let step = recovery
            .recover(
                &mut stream,
                DataInterruption::Resume,
                pending(),
                async |stream, offset| {
                    assert_eq!(*stream, "original");
                    assert_eq!(offset, 4133);
                    Ok("resumed")
                },
                async { Ok(()) },
                async { panic!("a successful resume needs no replacement") },
            )
            .await?;
        assert!(matches!(step, DataStep::Continue));
        assert_eq!(stream, "resumed");
        assert_eq!(recovery.accepted, 4133);
        Ok(())
    }

    #[tokio::test]
    async fn data_recovery_replaces_once_and_resets_the_offset() -> Result<()> {
        for interruption in [DataInterruption::Resume, DataInterruption::FreshSnapshot] {
            let mut recovery = DataRecovery { accepted: 37 };
            let mut stream = "original";
            let resumes = Cell::new(0);
            let replacements = Cell::new(0);
            let step = recovery
                .recover(
                    &mut stream,
                    interruption,
                    pending(),
                    async |_, offset| {
                        assert_eq!(offset, 37);
                        resumes.set(resumes.get() + 1);
                        Err(rex_api::ApiError::Protocol("resume ticket rejected".into()))
                    },
                    async { panic!("a failed resume cannot check control") },
                    async {
                        replacements.set(replacements.get() + 1);
                        Ok("fresh")
                    },
                )
                .await?;
            assert!(matches!(step, DataStep::FreshSnapshot));
            assert_eq!(
                resumes.get(),
                usize::from(interruption == DataInterruption::Resume)
            );
            assert_eq!(replacements.get(), 1);
            assert_eq!(stream, "fresh");
            assert_eq!(recovery.accepted, 0);
        }
        Ok(())
    }

    #[tokio::test]
    async fn data_recovery_stops_when_control_closes_during_resume() -> Result<()> {
        let mut recovery = DataRecovery { accepted: 37 };
        let mut stream = "original";
        let (start, started) = oneshot::channel();
        let (control, disconnected) = oneshot::channel::<()>();
        let (step, ()) = tokio::join!(
            recovery.recover(
                &mut stream,
                DataInterruption::Resume,
                async {
                    let _ = disconnected.await;
                },
                async move |_, offset| {
                    assert_eq!(offset, 37);
                    start.send(()).unwrap();
                    pending().await
                },
                async { panic!("control closed before the data stream resumed") },
                async { panic!("a closed control connection cannot replace the stream") },
            ),
            async {
                started.await.unwrap();
                drop(control);
            },
        );
        assert!(matches!(step?, DataStep::Closed));
        assert_eq!(stream, "original");
        assert_eq!(recovery.accepted, 37);
        Ok(())
    }

    #[tokio::test]
    async fn resumed_data_waits_for_a_reply_on_the_control_connection() -> Result<()> {
        let mut recovery = DataRecovery { accepted: 37 };
        let mut stream = "original";
        let (control, disconnected) = oneshot::channel::<()>();
        {
            let resume = recovery.recover(
                &mut stream,
                DataInterruption::Resume,
                async {
                    let _ = disconnected.await;
                },
                async |_, _| Ok("resumed"),
                pending(),
                async { panic!("a closed control connection cannot replace the stream") },
            );
            tokio::pin!(resume);
            assert!(futures_util::poll!(&mut resume).is_pending());
            drop(control);
            assert!(matches!(resume.await?, DataStep::Closed));
        }
        assert_eq!(stream, "original");
        assert_eq!(recovery.accepted, 37);
        Ok(())
    }

    #[tokio::test]
    async fn data_recovery_discards_results_ready_at_control_close() -> Result<()> {
        for interruption in [DataInterruption::Resume, DataInterruption::FreshSnapshot] {
            let mut recovery = DataRecovery { accepted: 37 };
            let mut stream = "original";
            let disconnected = Cell::new(false);
            let closed = std::future::poll_fn(|_| {
                if disconnected.get() {
                    std::task::Poll::Ready(())
                } else {
                    std::task::Poll::Pending
                }
            });
            let step = recovery
                .recover(
                    &mut stream,
                    interruption,
                    closed,
                    async |_, _| {
                        disconnected.set(true);
                        Ok("resumed")
                    },
                    async { panic!("control closed as the data stream resumed") },
                    async {
                        assert_eq!(interruption, DataInterruption::FreshSnapshot);
                        disconnected.set(true);
                        Ok("fresh")
                    },
                )
                .await?;
            assert!(matches!(step, DataStep::Closed));
            assert_eq!(stream, "original");
            assert_eq!(recovery.accepted, 37);
        }
        Ok(())
    }

    #[tokio::test]
    async fn final_progress_clear_survives_frame_channel_shutdown() -> Result<()> {
        let (frames, receiver) = async_channel::bounded(1);
        let initial = TerminalProgress {
            state: ghostty_vt::terminal::ProgressState::Indeterminate,
            percentage: None,
        };
        let (progress, latest) = watch::channel(Some(initial));
        let mut updates = PaneUpdates {
            receiver,
            consumed: Default::default(),
            progress: latest,
            output_watch: Default::default(),
        };
        drop(frames);
        let clear = async move {
            tokio::task::yield_now().await;
            progress.send_replace(None);
        };
        let (last, ()) = tokio::join!(updates.recv(), clear);
        assert!(matches!(last?, Update::Progress(None)));
        assert!(updates.recv().await.is_err());
        Ok(())
    }

    #[tokio::test]
    async fn scrollbar_drag_keeps_the_latest_row_without_skipping_wheel_input() {
        let (send, mut receive) = mpsc::unbounded_channel();
        for command in [
            Command::ScrollTo(20),
            Command::ScrollTo(50),
            Command::Scroll(-3),
            Command::ScrollTo(100),
        ] {
            send.send(command).unwrap();
        }
        drop(send);
        let mut buffered = None;
        assert!(matches!(
            next_command(&mut receive, &mut buffered).await,
            Some(Command::ScrollTo(50))
        ));
        assert!(matches!(
            next_command(&mut receive, &mut buffered).await,
            Some(Command::Scroll(-3))
        ));
        assert!(matches!(
            next_command(&mut receive, &mut buffered).await,
            Some(Command::ScrollTo(100))
        ));
    }

    #[tokio::test]
    async fn resize_backlog_keeps_final_size_and_input_order() {
        let (send, mut receive) = mpsc::unbounded_channel();
        let resize = |cols, reply| Command::Input {
            event: Input::Resize {
                cols,
                rows: 24,
                cell_width_px: 8,
                cell_height_px: 18,
            },
            reply,
            preview_resize: true,
        };
        let (reply, _receipt) = oneshot::channel();
        for command in [
            resize(80, None),
            resize(81, None),
            resize(82, Some(reply)),
            resize(83, None),
            Command::Input {
                event: Input::Paste("hello".into()),
                reply: None,
                preview_resize: false,
            },
            resize(84, None),
            resize(85, None),
            Command::Close,
        ] {
            send.send(command).unwrap();
        }
        drop(send);
        let mut buffered = None;
        let mut received = Vec::new();
        while let Some(command) = next_command(&mut receive, &mut buffered).await {
            match command {
                Command::Input {
                    event: Input::Resize { cols, .. },
                    reply,
                    ..
                } => {
                    assert_eq!(reply.is_some(), cols == 82);
                    received.push(cols.to_string());
                }
                Command::Input {
                    event: Input::Paste(text),
                    ..
                } => received.push(text),
                Command::Close => received.push("close".to_string()),
                _ => panic!("unexpected command"),
            }
        }
        assert_eq!(received, ["81", "82", "83", "hello", "85", "close"]);
    }

    #[test]
    fn local_resize_reflows_before_the_server_without_changing_its_terminal() -> Result<()> {
        let mut terminal = Terminal::new(ghostty_vt::terminal::Options {
            cols: 12,
            rows: 3,
            ..Default::default()
        })?;
        terminal.vt_write(b"abcdefghijkl");
        let mut source = None;
        let frame = resize_preview(&terminal, &mut source, 6, 4, 8, 18)?;
        assert_eq!((frame.cols, frame.rows), (6, 4));
        assert_eq!(
            frame.selected_text(GridPoint { row: 0, col: 0 }, GridPoint { row: 1, col: 5 }),
            "abcdefghijkl"
        );
        assert_eq!((terminal.cols()?, terminal.rows()?), (12, 3));
        let next = resize_preview(&terminal, &mut source, 8, 4, 8, 18)?;
        let cold = resize_preview(&terminal, &mut None, 8, 4, 8, 18)?;
        let start = GridPoint { row: 0, col: 0 };
        let end = GridPoint { row: 3, col: 7 };
        assert_eq!(
            next.selected_text(start, end),
            cold.selected_text(start, end)
        );
        Ok(())
    }

    #[test]
    fn find_navigates_between_scrollback_and_the_live_screen() -> Result<()> {
        let mut terminal = Terminal::new(ghostty_vt::terminal::Options {
            cols: 24,
            rows: 3,
            ..Default::default()
        })?;
        terminal.vt_write("first needle\r\n2\r\n3\r\n4\r\nlast needle".as_bytes());
        let mut search = Search::new(&terminal)?;
        search.set_needle(&terminal, Some("needle"))?;
        let mut renderer = GridRenderer::new()?;
        let mut results = Vec::new();
        for _ in 0..2 {
            let mut search_step = advance_find(&mut search, &terminal)?;
            while search_step.1 {
                search_step = advance_find(&mut search, &terminal)?;
            }
            let marks = search_step.0;
            assert_eq!(marks.count, 2);
            let (start, end) = marks.selected.expect("selected match scrolled into view");
            assert!(marks.visible.contains(&(start, end)));
            let frame = renderer.capture(&terminal)?;
            assert_eq!(frame.selected_text(start, end), "needle");
            results.push(frame.selected_text(
                GridPoint {
                    row: start.row,
                    col: 0,
                },
                end,
            ));
            assert!(search.select_next(&terminal)?);
        }
        results.sort();
        assert_eq!(results, ["first needle", "last needle"]);
        Ok(())
    }
}
