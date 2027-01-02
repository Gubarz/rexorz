//! Workspace messages, snapshots, and action types.

use super::{LayoutAction, ScratchpadRequest, SessionLayoutSpec, action::ActionOrigin};
use crate::{connection::revision, history::HistoryAction};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// Only shareable connection metadata is retained from the bootstrap response.
/// The full status object can include a Tailscale authentication URL.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServerIdentity {
    pub build: Option<ServerBuild>,
    pub pid: Option<u64>,
    pub instance_id: Option<String>,
    pub host_id: Option<String>,
    pub api_revision: u64,
    /// Original transport reported by Rex, even when the client connects through a relay.
    pub transport: Option<String>,
    pub started_at: Option<String>,
    /// The kernel identifies this control socket's peer as the reported Rex server,
    /// running under the current account. Forwarded connections fail this check.
    pub same_account_server_peer: bool,
}

impl ServerIdentity {
    pub fn supports_block_actions(&self) -> bool {
        self.api_revision >= revision::BLOCK_ACTIONS
    }

    pub fn supports_server_diagnostics(&self) -> bool {
        self.api_revision >= revision::SERVER_DIAGNOSTICS
            && matches!(self.transport.as_deref(), Some("unix" | "named_pipe"))
    }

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

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ServerBuild {
    pub rex_version: String,
    pub platform: String,
    pub commit: Option<String>,
    pub built_at: Option<String>,
    #[serde(default)]
    pub dirty: bool,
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
    #[serde(default)]
    pub host: Option<String>,
    pub block_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub creator_name: String,
    #[serde(default)]
    pub flavor: String,
    #[serde(default)]
    pub ui: Option<Vec<String>>,
    #[serde(default)]
    pub availability: Option<BlockAvailability>,
    #[serde(default)]
    pub drag: bool,
    #[serde(default, deserialize_with = "null_vec")]
    pub drop: Vec<String>,
    #[serde(default)]
    pub host_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct BlockAvailability {
    pub state: String,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub message: String,
}

impl WorkspaceBlock {
    pub fn is_terminal(&self) -> bool {
        if self.availability.is_some() {
            return false;
        }
        self.ui.as_ref().map_or_else(
            || self.creator_name == "com.superlogical.terminal",
            |kinds| kinds.iter().any(|kind| kind == "terminal"),
        )
    }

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

pub(super) fn null_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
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
    pub(super) fn split_position(self) -> (&'static str, &'static str) {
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
        origin: ActionOrigin,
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
    NewWindowIn(String),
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
    DetachBlock(String),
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
    LowerLayer(String),
    CloseLayer(String),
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
        options: serde_json::Map<String, serde_json::Value>,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_view_selects_the_advertised_terminal_interface() {
        for (creator, ui, terminal) in [
            ("com.superlogical.terminal", None, true),
            ("com.superlogical.fs", None, false),
            (
                "com.superlogical.fs",
                Some(serde_json::json!(["terminal"])),
                true,
            ),
            (
                "example.plugin",
                Some(serde_json::json!(["future", "terminal"])),
                true,
            ),
            (
                "com.superlogical.terminal",
                Some(serde_json::json!([])),
                false,
            ),
        ] {
            let mut value = serde_json::json!({"block_id": "block:1", "creator_name": creator});
            if let Some(ui) = ui {
                value["ui"] = ui;
            }
            let block: super::WorkspaceBlock = serde_json::from_value(value).unwrap();
            assert_eq!(block.is_terminal(), terminal);
        }
    }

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
            (77, ServerIdentity::supports_block_actions),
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
}
