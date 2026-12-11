//! A local Rex workspace and its server-ordered sessions, windows and layers.
use crate::connection::{
    Input, LocalPeer, PromptResponder, RequestRejected, Socket, TerminalData, WorkspaceControl,
    control_socket_with_revision, local_peer, ownership_args, revision, ticket_args,
};
use crate::history::{HistoryAction, Reversal, Walk};
use crate::prompt::PromptEvent;
use anyhow::{Context, Result, ensure};
use futures_util::{StreamExt, stream::FuturesUnordered};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(unix)]
use std::{
    ffi::OsStr,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
};
use tokio::time::{Instant, timeout, timeout_at};

mod action_pane;
pub use action_pane::{ActionPane, ActionPlacement, TerminalExit};
mod layout;
mod tiled;
pub use tiled::TileEdit;
mod navigation;
pub mod pairing;
pub(crate) mod program_resume;
pub use layout::{LayoutAction, TabOperation, TabPosition};
pub use program_resume::{ProgramResumeEvent, ProgramResumeSummary};
mod program_status;
mod session_layout;
pub use session_layout::{
    FloatTemplate, LayoutNodeTemplate, PaneTemplate, SHELL_FLAVOR, SessionLayoutSpec,
    SessionLayoutTemplate, SplitDirection, TabTemplate, validate_terminal_env,
};
mod scratchpads;
pub use scratchpads::{Scratchpad, ScratchpadKind, ScratchpadRequest, valid_scratchpad_name};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkspaceState {
    pub client_id: Option<String>,
    pub sessions: Vec<SessionInfo>,
    pub view: Option<SessionView>,
    pub keymap: Value,
    pub server: ServerIdentity,
    pub block_flavors: HashSet<String>,
    pub supports_terminal_env: bool,
    metadata: HashMap<String, PaneMetadata>,
    program_resumes: HashMap<String, ProgramResumeSummary>,
    other_views: HashMap<String, SessionView>,
}

/// Only shareable connection metadata is retained from the bootstrap response.
/// The full status object can include a Tailscale authentication URL.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerIdentity {
    pub build: Option<ServerBuild>,
    pub pid: Option<u64>,
    pub api_revision: u64,
    pub started_at: Option<String>,
    /// The kernel identifies this control socket's peer as the reported Rex server,
    /// running under the current account. Forwarded connections fail this check.
    pub same_account_server_peer: bool,
}

impl ServerIdentity {
    pub fn supports_visible_screen_capture(&self) -> bool {
        self.api_revision >= revision::TERMINAL_FORMAT_AREA
    }

    pub fn supports_undo_close(&self) -> bool {
        self.api_revision >= revision::UNDO_CLOSE
    }

    pub fn supports_window_transfer(&self) -> bool {
        self.api_revision >= revision::WINDOW_TRANSFER
    }

    pub fn supports_program_resume(&self) -> bool {
        self.api_revision >= revision::PROGRAM_RESUME
    }

    pub fn supports_resume_rules(&self) -> bool {
        self.supports_program_resume()
    }

    pub fn supports_listening_ports(&self) -> bool {
        self.api_revision >= revision::LISTENING_PORTS
    }

    pub fn supports_ssh_agent_forwarding(&self) -> bool {
        self.api_revision >= revision::SESSION_FORWARDING
    }

    pub fn supports_socket_forwarding(&self) -> bool {
        self.api_revision >= revision::SESSION_FORWARDING
    }

    pub fn supports_device_pairing(&self) -> bool {
        self.api_revision >= revision::DEVICE_PAIRING
    }
}

/// Revision information advertised by `server.status`, independent of a workspace connection.
#[derive(Clone, Copy, Debug)]
pub struct ServerStatus {
    api_revision: Option<u64>,
}

impl ServerStatus {
    pub fn from_json(status: &Value) -> Option<Self> {
        let api_revision = match status.as_object()?.get("api_revision") {
            Some(value) => Some(value.as_u64()?),
            None => None,
        };
        Some(Self { api_revision })
    }

    pub fn api_revision(self) -> Option<u64> {
        self.api_revision
    }

    pub fn supports_resume_rules(self) -> bool {
        self.api_revision.unwrap_or_default() >= revision::PROGRAM_RESUME
    }

    pub fn supports_tailscale_outbound(self) -> bool {
        self.api_revision.unwrap_or_default() >= revision::TAILSCALE_OUTBOUND
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ServerBuild {
    pub rex_version: String,
    pub platform: String,
    pub commit: Option<String>,
    pub built_at: Option<String>,
    #[serde(default)]
    pub dirty: bool,
}

#[cfg(unix)]
fn same_account_rex_server(peer: Option<LocalPeer>, reported: Option<u64>) -> bool {
    let Some(pid) = peer
        .filter(|p| p.uid() == rustix::process::geteuid().as_raw())
        .and_then(|p| u64::try_from(p.pid()?).ok())
        .filter(|p| Some(*p) == reported)
    else {
        return false;
    };
    // A forwarded socket can happen to have the remote server's numeric PID.
    // Verify the local process is the installed Rex server before sending a
    // startup command that references files on this machine.
    let proc = std::path::PathBuf::from(format!("/proc/{pid}"));
    let proc_exe = proc.join("exe");
    let Ok(executable) = std::fs::read_link(&proc_exe) else {
        return false;
    };
    let executable = match executable
        .as_os_str()
        .as_bytes()
        .strip_suffix(b" (deleted)")
    {
        Some(path) if std::fs::metadata(&proc_exe).is_ok_and(|metadata| metadata.nlink() == 0) => {
            Path::new(OsStr::from_bytes(path))
        }
        _ => executable.as_path(),
    };
    let Ok(argv) = std::fs::read(proc.join("cmdline")) else {
        return false;
    };
    argv.split(|&b| b == 0)
        .skip(1)
        .take(2)
        .eq([b"server".as_slice(), b"run".as_slice()])
        && (crate::server_executable::is_managed(executable)
            || crate::server_executable::path_executables().any(|path| path == executable))
}

#[cfg(windows)]
fn same_account_rex_server(peer: Option<LocalPeer>, reported: Option<u64>) -> bool {
    peer.is_some_and(|peer| Some(peer.pid()) == reported)
}

fn terminal_command(startup: Option<&[String]>) -> Result<Option<&[String]>> {
    let command = startup.filter(|args| !args.is_empty());
    if let Some(argv) = command {
        ensure!(
            !argv[0].is_empty() && argv.iter().all(|arg| !arg.contains('\0')),
            "Invalid startup command arguments"
        );
    }
    Ok(command)
}

fn terminal_layout(startup: Option<&[String]>) -> Result<Value> {
    let mut layout = json!({"block":{"flavor":SHELL_FLAVOR}});
    if let Some(argv) = terminal_command(startup)? {
        layout["block"]["options"] = json!({"shell":"none","command":argv});
    }
    Ok(layout)
}

pub struct LocalSessionCreator {
    socket: Socket,
    revision: u64,
}

impl LocalSessionCreator {
    pub async fn connect(path: &Path) -> Result<Self> {
        let (socket, revision) = timeout(
            Duration::from_secs(10),
            control_socket_with_revision(path, "cli", "rexorz"),
        )
        .await
        .context("Timed out connecting to Rex")??;
        Ok(Self { socket, revision })
    }

    pub async fn create(
        self,
        spec: &SessionLayoutSpec,
        startup: Option<&[String]>,
    ) -> Result<String> {
        let Self {
            mut socket,
            revision,
        } = self;
        let (_, status) = timeout(
            Duration::from_secs(10),
            crate::connection::request_with_events(
                &mut socket,
                "status",
                "server.status",
                json!({}),
                |_| {},
            ),
        )
        .await
        .context("Timed out verifying the local Rex server")??;
        let peer = local_peer(&socket);
        let pid = status["pid"].as_u64();
        ensure!(
            tokio::task::spawn_blocking(move || same_account_rex_server(peer, pid)).await?,
            "Opening local folders requires a personal Rex server on this machine"
        );
        let mut session = session_layout::RexLayoutSession::setup(socket, revision);
        session_layout::create_session(&mut session, spec, startup).await
    }
}

/// Create the first terminal for a host chosen before a workspace window is open.
/// A default command referring to this computer's files requires a directly connected,
/// same-account Rex server. Check the peer on the socket that will receive the command.
pub async fn create_host_session(
    path: &Path,
    configured: Option<&[String]>,
    local_default: Option<&[String]>,
    spec: Option<&SessionLayoutSpec>,
) -> Result<String> {
    use crate::connection::request_with_events;
    let setup_deadline = Instant::now() + Duration::from_secs(10);
    let (mut socket, revision) = timeout_at(
        setup_deadline,
        control_socket_with_revision(path, "cli", "rexorz"),
    )
    .await
    .context("timed out connecting to Rex for session creation")??;
    let startup = if configured.is_none() && local_default.is_some() {
        let (_, status) = timeout_at(
            setup_deadline,
            request_with_events(&mut socket, "status", "server.status", json!({}), |_| {}),
        )
        .await
        .context("timed out verifying the Rex server")??;
        let trusted = same_account_rex_server(local_peer(&socket), status["pid"].as_u64());
        local_default.filter(|_| trusted)
    } else {
        configured
    };
    if let Some(spec) = spec {
        let mut session = session_layout::RexLayoutSession::setup(socket, revision);
        return session_layout::create_session(&mut session, spec, startup).await;
    }
    let layout = terminal_layout(startup)?;
    let mut session = session_layout::RexLayoutSession::setup(socket, revision);
    let response = timeout_at(
        setup_deadline,
        session.request(
            "session.create",
            json!({"initial_windows":[{"layout":layout}]}),
        ),
    )
    .await
    .context("timed out creating Rex session")??;
    Ok(response["session_id"]
        .as_str()
        .context("new Rex session omitted its ID")?
        .to_owned())
}

#[derive(Clone, Debug, Default, PartialEq)]
struct PaneMetadata {
    onboarding_step: String,
    title: String,
    cwd: Option<String>,
    process_cwd: Option<String>,
    home: Option<String>,
    program: Option<String>,
    status: Option<String>,
    activity: Vec<ProgramStatus>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DesktopNotification {
    pub seq: u64,
    pub session: String,
    pub block: String,
    pub title: String,
    pub body: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlockEvent {
    pub seq: u64,
    pub session: String,
    pub block: String,
    pub creator: String,
    pub name: String,
    pub payload: Value,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct ProgramStatus {
    pub id: String,
    pub state: String,
    pub kind: Option<String>,
    pub title: String,
    pub msg: String,
    pub effective_app: String,
    pub updated_at: String,
    pub progress: Option<i64>,
    #[serde(skip)]
    pub blocked_since: Option<String>,
}

impl ProgramStatus {
    pub fn blocked_since(&self) -> &str {
        self.blocked_since.as_deref().unwrap_or(&self.updated_at)
    }
}

impl WorkspaceState {
    pub fn pane_resume(&self, block: &str) -> Option<&ProgramResumeSummary> {
        self.program_resumes.get(block)
    }

    pub fn resume_counts(&self) -> (usize, usize) {
        let ready = self
            .program_resumes
            .values()
            .filter(|pane| pane.ready)
            .count();
        (ready, self.program_resumes.len() - ready)
    }

    pub fn tab_title(&self, tab: &WorkspaceWindow, prefer_generated: bool) -> String {
        if let Some(label) = tab.custom_label() {
            return label.to_owned();
        }
        tab.title_block()
            .map(|block| self.display_title(block, prefer_generated))
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_default()
    }

    pub fn display_title(&self, block: &WorkspaceBlock, prefer_generated: bool) -> String {
        if prefer_generated
            && !block.has_custom_label()
            && let Some(program) = self.pane_program(block).filter(|p| !p.is_empty())
        {
            let windows = self.windows_server();
            let program = if windows || crate::files::windows_path(program) {
                let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
                if let Some((stem, extension)) = name.rsplit_once('.')
                    && !stem.is_empty()
                    && extension.eq_ignore_ascii_case("exe")
                {
                    stem
                } else {
                    name
                }
            } else {
                program
            };
            if let Some(cwd) = self.pane_cwd(block) {
                let windows = windows || crate::files::windows_path(cwd);
                let cwd = cwd_path(cwd, windows);
                let cwd = cwd.as_ref();
                if windows
                    && let Some(directory) = self
                        .pane_home(block)
                        .and_then(|home| windows_home_path(cwd, home))
                {
                    return format!("{program} — {directory}");
                }
                let separators: &[_] = if windows { &['/', '\\'] } else { &['/'] };
                let directory = cwd
                    .trim_end_matches(separators)
                    .rsplit(separators)
                    .next()
                    .unwrap_or(cwd);
                if !directory.is_empty() {
                    return format!("{program} — {directory}");
                }
            }
            return program.to_owned();
        }
        self.pane_title(block)
    }

    pub fn session_view(&self, id: &str) -> Option<&SessionView> {
        self.view
            .as_ref()
            .filter(|view| view.session_id == id)
            .or_else(|| self.other_views.get(id))
    }

    pub fn pane_activity(&self, block: &str) -> &[ProgramStatus] {
        self.metadata
            .get(block)
            .map_or(&[], |meta| meta.activity.as_slice())
    }

    pub fn onboarding_step(&self, id: &str) -> &str {
        self.metadata
            .get(id)
            .map_or("", |m| m.onboarding_step.as_str())
    }
    pub fn pane_title(&self, block: &WorkspaceBlock) -> String {
        if block.has_custom_label() {
            return block.label.clone();
        }
        self.metadata
            .get(&block.block_id)
            .map(|m| &m.title)
            .filter(|title| !title.is_empty())
            .unwrap_or(&block.label)
            .clone()
    }

    pub fn pane_cwd(&self, block: &WorkspaceBlock) -> Option<&str> {
        let pane = self.metadata.get(&block.block_id)?;
        pane.cwd.as_deref().or(pane.process_cwd.as_deref())
    }

    fn windows_server(&self) -> bool {
        self.server
            .build
            .as_ref()
            .is_some_and(|build| build.platform.split(['-', '/', '_']).next() == Some("windows"))
    }

    pub fn pane_cwd_label(&self, block: &WorkspaceBlock) -> Option<String> {
        let cwd = self.pane_cwd(block)?;
        Some(display_cwd(
            cwd,
            self.pane_home(block),
            self.windows_server(),
        ))
    }

    pub fn pane_home(&self, block: &WorkspaceBlock) -> Option<&str> {
        self.metadata.get(&block.block_id)?.home.as_deref()
    }

    pub fn pane_program(&self, block: &WorkspaceBlock) -> Option<&str> {
        self.metadata.get(&block.block_id)?.program.as_deref()
    }

    pub fn pane_status(&self, block: &WorkspaceBlock) -> Option<&str> {
        self.metadata.get(&block.block_id)?.status.as_deref()
    }
}

fn cwd_path(value: &str, windows: bool) -> std::borrow::Cow<'_, str> {
    // OSC 7 names the shell's host in its authority. Only the path is shown.
    let Some(path) = value
        .strip_prefix("file://")
        .and_then(|uri| uri.find('/').map(|i| &uri[i..]))
    else {
        return value.into();
    };
    let path = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    if windows
        && let Some(drive_path) = path
            .strip_prefix('/')
            .filter(|p| crate::files::windows_drive_path(p))
    {
        return drive_path.replace('/', "\\").into();
    }
    path
}

fn display_cwd(cwd: &str, home: Option<&str>, windows: bool) -> String {
    let windows =
        windows || crate::files::windows_path(cwd) || home.is_some_and(crate::files::windows_path);
    let path = cwd_path(cwd, windows);
    if let Some(home) = home.filter(|h| !h.is_empty()) {
        if windows {
            if let Some(label) = windows_home_path(&path, home) {
                return label;
            }
        } else if let Ok(relative) = std::path::Path::new(path.as_ref()).strip_prefix(home) {
            return if relative.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~/{}", relative.display())
            };
        }
    }
    path.into_owned()
}

fn windows_home_path(cwd: &str, home: &str) -> Option<String> {
    let separators = ['/', '\\'];
    let home = home.trim_end_matches(separators);
    if home.is_empty() {
        return None;
    }
    let mut relative = cwd.trim_end_matches(separators).split(separators);
    for component in home.split(separators) {
        if !relative.next()?.eq_ignore_ascii_case(component) {
            return None;
        }
    }
    let mut name = String::from("~");
    for component in relative {
        name.push('\\');
        name.push_str(component);
    }
    Some(name)
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SessionInfo {
    pub session_id: String,
    pub label: String,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct SessionView {
    pub session_id: String,
    pub revision: u64,
    #[serde(default)]
    pub label: String,
    pub active_window_id: Option<String>,
    #[serde(default, deserialize_with = "null_vec")]
    pub windows: Vec<WorkspaceWindow>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct WorkspaceWindow {
    pub window_id: String,
    #[serde(default)]
    pub label: String,
    pub focused_block_id: Option<String>,
    pub zoomed_block_id: Option<String>,
    pub tiled_zoomed_block_id: Option<String>,
    #[serde(deserialize_with = "null_vec")]
    pub layers: Vec<WorkspaceLayer>,
}

impl WorkspaceWindow {
    pub fn custom_label(&self) -> Option<&str> {
        (!self.label.trim().is_empty() && !self.has_default_label()).then_some(self.label.as_str())
    }

    fn has_default_label(&self) -> bool {
        // Rex represents an unset window label as "Window " and the last eight ID digits.
        self.label.strip_prefix("Window ").is_some_and(|suffix| {
            suffix.len() == 8
                && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
                && self.window_id.starts_with("window:")
                && self.window_id.ends_with(suffix)
        })
    }

    pub fn title_block(&self) -> Option<&WorkspaceBlock> {
        let mut blocks = self
            .layers
            .iter()
            .filter(|layer| layer.state.as_deref() != Some("minimized"))
            .flat_map(|layer| &layer.blocks);
        let first = blocks.next()?;
        match self.focused_block_id.as_deref() {
            None => Some(first),
            Some(id) if first.block_id == id => Some(first),
            Some(id) => blocks.find(|block| block.block_id == id).or(Some(first)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct WorkspaceLayer {
    pub layer_id: String,
    pub kind: String,
    pub state: Option<String>,
    #[serde(deserialize_with = "revision::deserialize_rect")]
    pub bounds: [f32; 4],
    pub layout: Option<LayoutNode>,
    #[serde(deserialize_with = "null_vec")]
    pub blocks: Vec<WorkspaceBlock>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct LayoutNode {
    #[serde(deserialize_with = "revision::deserialize_rect")]
    pub rect: [f32; 4],
    pub block_id: Option<String>,
    pub split: Option<Box<LayoutSplit>>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct LayoutSplit {
    pub split_id: String,
    pub direction: String,
    pub ratio: f32,
    pub before: LayoutNode,
    pub after: LayoutNode,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct WorkspaceBlock {
    pub block_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub creator_name: String,
    #[serde(default)]
    pub flavor: String,
}

impl WorkspaceBlock {
    pub fn has_custom_label(&self) -> bool {
        if self.label.is_empty() || self.flavor.rsplit('.').next() == Some(&self.label) {
            return false;
        }
        // New blocks start with the flavor name. Clearing a label uses the last eight ID digits.
        !self.label.strip_prefix("Block ").is_some_and(|suffix| {
            suffix.len() == 8
                && self.block_id.starts_with("block:")
                && self.block_id.ends_with(suffix)
        })
    }
}

fn null_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn split_position(self) -> (&'static str, &'static str) {
        match self {
            Self::Left => ("horizontal", "before"),
            Self::Right => ("horizontal", "after"),
            Self::Up => ("vertical", "before"),
            Self::Down => ("vertical", "after"),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FocusTarget {
    Tab(String),
    Pane(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalDirectorySource {
    pub session_id: String,
    pub block_id: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WorkspaceAction {
    WithStartupCommand(Box<WorkspaceAction>, Vec<String>),
    WithDirectorySource(Box<WorkspaceAction>, Option<TerminalDirectorySource>),
    PerformServer {
        action: String,
        args: Value,
        origin: String,
        block_id: Option<String>,
    },
    Refresh,
    ReloadConfig,
    Layout(LayoutAction),
    History(HistoryAction),
    SelectSession(String),
    /// Apply a tab close or a session or tab rename without switching sessions.
    ForSession {
        session_id: String,
        action: Box<WorkspaceAction>,
    },
    MoveSession {
        session_id: String,
        before_session_id: Option<String>,
    },
    NewSession,
    NewSessionWithLayout(SessionLayoutSpec),
    NewWindow,
    ToggleScratchpad(ScratchpadRequest),
    FocusWindow(String),
    MoveWindow {
        window_id: String,
        before_window_id: Option<String>,
    },
    FocusBlock(String),
    FloatBlock {
        block_id: String,
        bounds: [f32; 4],
    },
    DockBlock {
        block_id: String,
        anchor: String,
    },
    NewFloating {
        window_id: String,
        bounds: [f32; 4],
    },
    SetFloating {
        layer_id: String,
        minimized: bool,
        focus: bool,
    },
    SetFloatingGroup {
        layers: Vec<String>,
        minimized: bool,
    },
    RaiseLayer(String),
    ResizeFloating {
        layer_id: String,
        bounds: [f32; 4],
    },
    FocusDirection(Direction),
    Split {
        block_id: String,
        direction: Direction,
    },
    SplitBlock {
        block_id: String,
        direction: Direction,
        flavor: String,
    },
    ResizeSplit {
        direction: Direction,
        before: String,
        after: String,
        ratio: f32,
    },
    ZoomBlock(String),
    CloseBlock(String),
    CloseWindow(String),
    UndoClose,
    RenameSession(String),
    RenameWindow {
        window_id: String,
        label: String,
    },
    RenameBlock {
        block_id: String,
        label: String,
    },
}

impl WorkspaceAction {
    pub fn in_session(self, session_id: String) -> Self {
        Self::ForSession {
            session_id,
            action: Box::new(self),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Property {
    OnboardingStep,
    Title,
    Cwd,
    Status,
    Process,
}

impl Property {
    const ALL: [Self; 4] = [Self::Title, Self::Cwd, Self::Status, Self::Process];
    fn method(self) -> &'static str {
        match self {
            Self::OnboardingStep => "com.superlogical.onboarding.state",
            Self::Title => "com.superlogical.terminal.title",
            Self::Cwd => "com.superlogical.terminal.pwd",
            Self::Status => "com.superlogical.terminal.program_status",
            Self::Process => "com.superlogical.terminal.process",
        }
    }
}

const MAX_BLOCK_EVENTS: usize = 256;
pub const DEFAULT_UNDO_CLOSE_SECS: u64 = 60;
pub const MAX_UNDO_CLOSE_SECS: u64 = 600;

#[derive(Default)]
struct Pending {
    notifications: VecDeque<DesktopNotification>,
    block_events: VecDeque<BlockEvent>,
    terminal_exits: VecDeque<TerminalExit>,
    catalog_seq: u64,
    keymap_seq: u64,
    views: HashMap<String, u64>,
    properties: HashMap<String, [u64; 5]>,
    program_resumes: HashMap<String, (u64, Option<ProgramResumeSummary>)>,
    program_status: HashMap<String, program_status::Pending>,
}

impl Pending {
    fn observe(&mut self, message: &Value) {
        let Some(seq) = message["seq"].as_u64() else {
            return;
        };
        let envelope = &message["payload"];
        match envelope["type"].as_str() {
            Some("session_created" | "session_destroyed" | "session_moved") => {
                self.catalog_seq = self.catalog_seq.max(seq);
            }
            Some("keymap_changed") => self.keymap_seq = self.keymap_seq.max(seq),
            Some("session_event") => {
                let session = &envelope["payload"];
                let event = &session["event"];
                match event["type"].as_str() {
                    Some("session_label_changed") => self.catalog_seq = self.catalog_seq.max(seq),
                    Some("block_event") => {
                        let block = &event["payload"];
                        let creator = block["creator_name"].as_str();
                        if creator == Some("com.superlogical.terminal")
                            && block["name"] == program_resume::EVENT
                        {
                            if let Some(id) = block["block_id"].as_str()
                                && let Ok(change) =
                                    serde_json::from_value::<program_resume::ResumeChange>(
                                        block["payload"].clone(),
                                    )
                            {
                                self.resume_changed(id, seq, change.summary());
                            }
                            return;
                        }
                        if let Some(creator) = creator
                            && !matches!(
                                creator,
                                "com.superlogical.terminal" | "com.superlogical.onboarding"
                            )
                        {
                            if let (Some(sid), Some(bid), Some(name)) = (
                                session["session_id"].as_str(),
                                block["block_id"].as_str(),
                                block["name"].as_str(),
                            ) {
                                if self.block_events.len() == MAX_BLOCK_EVENTS {
                                    self.block_events.pop_front();
                                }
                                self.block_events.push_back(BlockEvent {
                                    seq,
                                    session: sid.into(),
                                    block: bid.into(),
                                    creator: creator.into(),
                                    name: name.into(),
                                    payload: block["payload"].clone(),
                                });
                            }
                            return;
                        }
                        if block["name"] == "desktop_notification"
                            && block["creator_name"] == "com.superlogical.terminal"
                            && let (Some(sid), Some(bid)) =
                                (session["session_id"].as_str(), block["block_id"].as_str())
                        {
                            if self.notifications.len() == 64 {
                                self.notifications.pop_front();
                            }
                            self.notifications.push_back(DesktopNotification {
                                seq,
                                session: sid.into(),
                                block: bid.into(),
                                title: block["payload"]["title"].as_str().unwrap_or("").into(),
                                body: block["payload"]["body"].as_str().unwrap_or("").into(),
                            });
                            return;
                        }
                        if block["name"] == "child_exited"
                            && block["creator_name"] == "com.superlogical.terminal"
                            && let (Some(session), Some(id)) =
                                (session["session_id"].as_str(), block["block_id"].as_str())
                        {
                            self.resume_changed(id, seq, None);
                            if self.terminal_exits.len() == MAX_BLOCK_EVENTS {
                                self.terminal_exits.pop_front();
                            }
                            self.terminal_exits.push_back(TerminalExit {
                                session: session.into(),
                                block: id.into(),
                                code: block["payload"]["exit_code"].as_i64(),
                                error: block["payload"]["error"].as_str().map(str::to_owned),
                            });
                        }
                        let property = match block["name"].as_str() {
                            Some("step_changed") => Property::OnboardingStep,
                            Some("title_changed") => Property::Title,
                            Some("pwd_changed") => Property::Cwd,
                            Some("process_changed" | "child_exited") => Property::Process,
                            Some("program_status_changed" | "program_status_removed") => {
                                Property::Status
                            }
                            _ => return,
                        };
                        if let Some(id) = block["block_id"].as_str() {
                            if property == Property::Status
                                && creator == Some("com.superlogical.terminal")
                                && let Some(name) = block["name"].as_str()
                            {
                                self.program_status
                                    .entry(id.to_owned())
                                    .or_default()
                                    .observe(seq, name, &block["payload"]);
                            }
                            let watermarks = match self.properties.get_mut(id) {
                                Some(watermarks) => watermarks,
                                None => self.properties.entry(id.to_owned()).or_default(),
                            };
                            let at = &mut watermarks[property as usize];
                            *at = (*at).max(seq);
                        }
                    }
                    Some("session_view_changed") => {
                        if let (Some(id), Some(revision)) = (
                            session["session_id"].as_str(),
                            event["payload"]["revision"].as_u64(),
                        ) {
                            let latest = self.views.entry(id.to_owned()).or_default();
                            *latest = (*latest).max(revision);
                        }
                    }
                    _ => (),
                }
            }
            _ => (),
        }
    }

    fn resume_changed(&mut self, id: &str, seq: u64, summary: Option<ProgramResumeSummary>) {
        if self.program_resumes.get(id).is_none_or(|(at, _)| seq > *at) {
            self.program_resumes.insert(id.into(), (seq, summary));
        }
    }
}

pub struct Workspace {
    path: PathBuf,
    terminal_compression: bool,
    socket: WorkspaceControl,
    state: WorkspaceState,
    next_id: u64,
    pending: Pending,
    catalog_at: u64,
    keymap_at: u64,
    key_defaults: Option<Value>,
    server_keymap: Option<bool>,
    local_keymap: Option<fn(&Value) -> Value>,
    properties_at: HashMap<String, [Option<u64>; 5]>,
    resume_at: HashMap<String, u64>,
    resume_available: bool,
    client_actions: Vec<(String, Value)>,
    requested_ownership: HashSet<String>,
    undo_close_seconds: u64,
    undo_attachments: HashMap<String, Instant>,
    history_walk: Option<Walk>,
    track_session_selection: bool,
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
            keymap_at: 0,
            key_defaults: None,
            server_keymap: None,
            local_keymap: None,
            properties_at: HashMap::new(),
            resume_at: HashMap::new(),
            resume_available: false,
            client_actions: Vec::new(),
            requested_ownership: HashSet::new(),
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
        self.read_snapshots(
            [
                (true, "server.version", json!({})),
                (false, "block_creator.list", json!({})),
            ]
            .into_iter(),
            |workspace, version, result| {
                let (_, value) = match result {
                    Ok(response) => response,
                    Err(error) if error.is::<RequestRejected>() => return Ok(()),
                    Err(error) => return Err(error),
                };
                if version {
                    workspace.state.server.build = serde_json::from_value(value).ok();
                } else {
                    workspace.state.block_flavors = session_layout::flavor_names(&value);
                    workspace.state.supports_terminal_env =
                        session_layout::supports_terminal_env(&value);
                    workspace.resume_available = workspace.state.server.supports_program_resume()
                        && value["creators"].as_array().is_some_and(|creators| {
                            creators.iter().any(|creator| {
                                creator["name"] == "com.superlogical.terminal"
                                    && creator["api"]["methods"]["program_resume_records"]
                                        .is_object()
                            })
                        });
                }
                Ok(())
            },
        )
        .await?;
        self.state.server.same_account_server_peer = local.await?;
        self.bootstrap_pending = false;
        self.refresh().await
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
                    .any(|b| b.block_id == block && b.creator_name == "com.superlogical.terminal")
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
                    .downcast_ref::<RequestRejected>()
                    .and_then(RequestRejected::code)
                    .is_some_and(|c| {
                        matches!(c, "not_found" | "block_not_found" | "session_not_found")
                    }) => {}
            Err(error) => return Err(error),
        }
        self.requested_ownership.remove(block);
        Ok(())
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
                if error
                    .downcast_ref::<RequestRejected>()
                    .and_then(RequestRejected::code)
                    == Some("method_not_found") =>
            {
                false
            }
            Err(error) => return Err(error),
        };
        self.server_keymap = Some(supported);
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

    fn request_id(&mut self) -> Result<u64> {
        self.next_id = self
            .next_id
            .checked_add(1)
            .context("Rex request ID overflow")?;
        Ok(self.next_id)
    }

    async fn rpc(&mut self, method: &'static str, payload: Value) -> Result<(u64, Value)> {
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
        self.state.other_views.retain(|id, _| {
            Some(id.as_str()) != active && self.state.sessions.iter().any(|s| &s.session_id == id)
        });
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
                Err(e)
                    if e.downcast_ref::<RequestRejected>()
                        .and_then(RequestRejected::code)
                        == Some("session_not_found") =>
                {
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
        let undo_expiry = self.undo_attachments.values().copied().min();
        while self.pending.notifications.is_empty()
            && self.pending.block_events.is_empty()
            && self.pending.terminal_exits.is_empty()
            && self.pending.catalog_seq <= self.catalog_at
            && !self.view_dirty()
            && !self.keys_dirty()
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

    async fn select_session(&mut self, id: &str) -> Result<()> {
        let (_, mut attached) = self.rpc("session.attach", json!({"session_id":id})).await?;
        let view: SessionView = serde_json::from_value(attached["view"].take())
            .context("invalid Rex session attachment")?;
        ensure!(view.session_id == id, "wrong session in Rex attachment");
        self.undo_attachments.remove(id);
        if let Some(old) = self.state.view.replace(view)
            && old.session_id != id
        {
            self.requested_ownership.clear();
            self.detach_session(&old.session_id).await?;
        }
        Ok(())
    }

    /// A session may disappear between list and view/attach. In that case reread the catalog
    /// and choose a surviving session, including the empty-server case.
    async fn reconcile(&mut self, mut list: bool, mut read_view: bool) -> Result<()> {
        for pass in 0..4 {
            if list || self.pending.catalog_seq > self.catalog_at {
                let (seq, mut response) = self.rpc("session.list", json!({})).await?;
                self.state.sessions = sessions(&mut response)?;
                self.catalog_at = seq;
                self.pending
                    .views
                    .retain(|id, _| self.state.sessions.iter().any(|s| &s.session_id == id));
                if self.state.view.as_ref().is_some_and(|v| {
                    !self
                        .state
                        .sessions
                        .iter()
                        .any(|s| s.session_id == v.session_id)
                }) {
                    self.state.view = None;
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
                if error
                    .downcast_ref::<RequestRejected>()
                    .and_then(RequestRejected::code)
                    == Some("session_not_found")
                {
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
                            && error
                                .downcast_ref::<RequestRejected>()
                                .and_then(RequestRejected::code)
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
                    .filter(|b| {
                        matches!(
                            b.creator_name.as_str(),
                            "com.superlogical.terminal" | "com.superlogical.onboarding"
                        )
                    })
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
                let payload = json!({"session_id":session_id, "block_id":id, "args":{}});
                ((id, property, dirty_seq), property.method(), payload)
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
                Err(error) if error.is::<RequestRejected>() => {
                    *at = Some(dirty_seq);
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            let metadata = workspace.state.metadata.entry(id.clone()).or_default();
            match property {
                Property::OnboardingStep => {
                    metadata.onboarding_step = result["step"].as_str().unwrap_or("").into()
                }
                Property::Title => {
                    metadata.title = result["title"].as_str().unwrap_or_default().into()
                }
                Property::Cwd => metadata.cwd = result["pwd"].as_str().map(str::to_owned),
                Property::Process => {
                    let process = result
                        .get("foreground")
                        .filter(|p| !p.is_null())
                        .unwrap_or(&result["child"]);
                    metadata.program = ["script", "argv0", "name"]
                        .iter()
                        .filter_map(|key| process[*key].as_str())
                        .filter_map(|path| Path::new(path).file_name()?.to_str())
                        .map(|name| name.trim_start_matches('-'))
                        .find(|name| !name.is_empty())
                        .map(str::to_owned);
                    metadata.process_cwd = process["cwd"].as_str().map(str::to_owned);
                    metadata.home = result["home"].as_str().map(str::to_owned);
                }
                Property::Status => {
                    let mut snapshot = serde_json::from_value::<Option<Vec<ProgramStatus>>>(
                        result["records"].clone(),
                    )?
                    .unwrap_or_default();
                    if let Some(pending) = workspace.pending.program_status.get_mut(&id) {
                        if pending.reconcile(seq, &metadata.activity, &mut snapshot) {
                            workspace.pending.program_status.remove(&id);
                        }
                    } else {
                        program_status::retain_times(&metadata.activity, &mut snapshot);
                    }
                    metadata.activity = snapshot;
                    metadata.status = ["blocked", "error", "working", "done", "idle"]
                        .into_iter()
                        .find(|status| metadata.activity.iter().any(|r| r.state == *status))
                        .map(str::to_owned);
                }
            }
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
                Err(error) if error.is::<RequestRejected>() => {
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

    async fn record_selection(&mut self) -> Result<()> {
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
                Property::Process.method(),
                json!({"session_id":source.session_id,"block_id":source.block_id,"args":{}}),
            )
            .await
        {
            Ok((_, process)) => process,
            Err(error) if error.is::<RequestRejected>() => return Ok(layout),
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
            } => (
                "session.new_split",
                split_payload(&block_id, direction, json!({"block":{"flavor":flavor}})),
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

    async fn undoable_close(&mut self, method: &'static str, mut args: Value) -> Result<()> {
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
        let closed = self.rpc(method, args).await;
        if inactive && closed.is_ok() && method != "session.destroy" {
            // Leave time for an undo sent just before the server's deadline.
            let deadline = Instant::now() + Duration::from_secs(seconds + 5);
            let held = self.undo_attachments.entry(session).or_insert(deadline);
            *held = (*held).max(deadline);
            return Ok(());
        }
        if attached_for_close {
            let detached = self.detach_session(&session).await;
            if detached.is_err() {
                self.undo_attachments.insert(session, Instant::now());
            }
            closed?;
            return detached;
        }
        closed.map(|_| ())
    }

    async fn detach_session(&mut self, session: &str) -> Result<()> {
        match self
            .rpc("session.detach", json!({"session_id":session}))
            .await
        {
            Ok(_) => Ok(()),
            Err(error)
                if matches!(
                    error
                        .downcast_ref::<RequestRejected>()
                        .and_then(RequestRejected::code),
                    Some("not_found" | "session_not_found")
                ) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    async fn expire_undo_attachments(&mut self) -> Result<()> {
        self.undo_attachments.retain(|id, _| {
            self.state
                .sessions
                .iter()
                .any(|session| &session.session_id == id)
        });
        let now = Instant::now();
        while let Some(session) = self
            .undo_attachments
            .iter()
            .find_map(|(id, &deadline)| (deadline <= now).then(|| id.clone()))
        {
            self.detach_session(&session).await?;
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

fn split_payload(block_id: &str, direction: Direction, layout: Value) -> Value {
    let (direction, side) = direction.split_position();
    let mut args = json!({"anchor_id":block_id,"direction":direction,"side":side,"focus":true});
    args["layout"] = layout;
    args
}

fn sessions(response: &mut Value) -> Result<Vec<SessionInfo>> {
    let entries = response
        .get_mut("sessions")
        .context("Rex omitted session list")?
        .take();
    Ok(serde_json::from_value::<Option<Vec<SessionInfo>>>(entries)?.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_capabilities_start_at_their_negotiated_revisions() {
        let capabilities = [
            (
                15,
                ServerIdentity::supports_listening_ports as fn(&ServerIdentity) -> bool,
            ),
            (20, ServerIdentity::supports_undo_close),
            (22, ServerIdentity::supports_window_transfer),
            (24, ServerIdentity::supports_program_resume),
            (24, ServerIdentity::supports_resume_rules),
            (29, ServerIdentity::supports_ssh_agent_forwarding),
            (29, ServerIdentity::supports_socket_forwarding),
            (30, ServerIdentity::supports_device_pairing),
            (37, ServerIdentity::supports_visible_screen_capture),
        ];
        for (minimum, supports) in capabilities {
            let mut server = ServerIdentity {
                api_revision: minimum - 1,
                ..ServerIdentity::default()
            };
            assert!(!supports(&server), "before revision {minimum}");
            server.api_revision = minimum;
            assert!(supports(&server), "at revision {minimum}");
        }
    }

    #[test]
    fn server_status_preserves_missing_and_invalid_revisions() -> Result<()> {
        let unversioned =
            ServerStatus::from_json(&json!({})).context("server status without a revision")?;
        assert_eq!(unversioned.api_revision(), None);
        assert!(!unversioned.supports_resume_rules());
        assert!(!unversioned.supports_tailscale_outbound());
        assert!(ServerStatus::from_json(&Value::Null).is_none());
        for invalid in [json!(null), json!("24"), json!(-1), json!(24.5)] {
            assert!(ServerStatus::from_json(&json!({"api_revision": invalid})).is_none());
        }
        for (revision, resume, outbound) in [
            (23, false, false),
            (24, true, false),
            (31, true, false),
            (32, true, true),
            (38, true, true),
        ] {
            let status = ServerStatus::from_json(&json!({"api_revision": revision}))
                .context("server status with advertised revision")?;
            assert_eq!(status.api_revision(), Some(revision));
            assert_eq!(status.supports_resume_rules(), resume);
            assert_eq!(status.supports_tailscale_outbound(), outbound);
        }
        Ok(())
    }

    #[test]
    fn directory_labels_use_the_panes_home_and_decode_osc7_only() {
        assert_eq!(
            display_cwd("file://build/home/rex/my%20repo", Some("/home/rex"), false),
            "~/my repo"
        );
        assert_eq!(display_cwd("/home/rex", Some("/home/rex"), false), "~");
        assert_eq!(
            display_cwd("/home/rex2/%20", Some("/home/rex"), false),
            "/home/rex2/%20"
        );
        assert_eq!(display_cwd("file:///opt/a%20b", None, false), "/opt/a b");
        assert_eq!(
            display_cwd(
                "file:///C:/Users/me/My%20Project",
                Some(r"c:\Users\Me"),
                true
            ),
            r"~\My Project"
        );
        assert_eq!(display_cwd("file:///C:/Docs", None, true), r"C:\Docs");
        assert_eq!(display_cwd("file:///C:/Docs", None, false), "/C:/Docs");
    }

    #[test]
    fn generated_titles_use_the_server_path_separators() {
        let pane = WorkspaceBlock {
            block_id: "block:terminal".into(),
            label: String::new(),
            creator_name: String::new(),
            flavor: SHELL_FLAVOR.into(),
        };
        let mut state = WorkspaceState::default();
        let mut meta = PaneMetadata {
            cwd: Some(r"\\fileserver\workspace\My Project\".into()),
            home: Some(r"\\FileServer/workspace\".into()),
            program: Some(r"C:\Program Files\PowerShell\pwsh.EXE".into()),
            ..Default::default()
        };
        state.server.build = Some(ServerBuild {
            rex_version: "test".into(),
            platform: "windows-amd64".into(),
            commit: None,
            built_at: None,
            dirty: false,
        });
        state.metadata.insert(pane.block_id.clone(), meta.clone());
        assert_eq!(state.display_title(&pane, true), r"pwsh — ~\My Project");
        state.server.build = None;
        assert_eq!(state.display_title(&pane, true), r"pwsh — ~\My Project");
        assert_eq!(
            windows_home_path(r"C:\Work\", "c:/work").as_deref(),
            Some("~")
        );
        assert_eq!(windows_home_path(r"C:\Workspace", r"C:\Work"), None);
        meta.cwd = Some(r"/home/rex/dir\literal/".into());
        meta.program = Some("bash".into());
        state.metadata.insert(pane.block_id.clone(), meta);
        assert_eq!(state.display_title(&pane, true), r"bash — dir\literal");
    }

    #[test]
    fn buffers_custom_block_events_in_order_and_bounds_the_queue() {
        let event = |seq, creator| {
            json!({
                "seq": seq,
                "payload": {
                    "type": "session_event",
                    "payload": {
                        "session_id": "session:fixture",
                        "event": {
                            "type": "block_event",
                            "payload": {
                                "block_id": "block:fixture",
                                "creator_name": creator,
                                "name": "changed",
                                "payload": {"count": seq},
                            },
                        },
                    },
                },
            })
        };
        let mut pending = Pending::default();
        for creator in ["com.superlogical.terminal", "com.superlogical.onboarding"] {
            pending.observe(&event(0, creator));
        }
        assert!(pending.block_events.is_empty());
        for seq in 1..=MAX_BLOCK_EVENTS + 2 {
            pending.observe(&event(seq, "org.example.counter"));
        }
        let events: Vec<_> = pending.block_events.drain(..).collect();
        assert_eq!(events.len(), MAX_BLOCK_EVENTS);
        assert_eq!(
            events[0],
            BlockEvent {
                seq: 3,
                session: "session:fixture".into(),
                block: "block:fixture".into(),
                creator: "org.example.counter".into(),
                name: "changed".into(),
                payload: json!({"count": 3}),
            }
        );
        assert_eq!(
            events[MAX_BLOCK_EVENTS - 1].seq,
            MAX_BLOCK_EVENTS as u64 + 2
        );
        assert!(pending.block_events.is_empty());
    }
}
