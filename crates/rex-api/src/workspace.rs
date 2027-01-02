//! A local Rex workspace and its server-ordered sessions, windows and layers.

pub mod action;
pub mod chord;
pub mod client;
pub mod keymap;
pub mod queries;
pub mod sessions;
pub mod state;
pub mod types;

pub use client::{DEFAULT_UNDO_CLOSE_SECS, MAX_UNDO_CLOSE_SECS, Workspace};
pub use sessions::{
    LocalSessionCreator, create_host_session, destroy_session, list_sessions, session_view,
};
pub use state::WorkspaceState;
use types::null_vec;
pub use types::{
    BlockEvent, DesktopNotification, Direction, FocusTarget, LayoutNode, LayoutSplit,
    ProgramStatus, ServerBuild, ServerIdentity, SessionInfo, SessionView, TerminalDirectorySource,
    WorkspaceAction, WorkspaceBlock, WorkspaceLayer, WorkspaceWindow,
};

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
