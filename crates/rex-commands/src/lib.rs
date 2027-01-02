//! Built-in workspace commands, in Rex registration order.

pub mod copy;
pub mod direction;
pub mod files;
pub mod floating;
pub mod host;
pub mod layout;
pub mod navigation;
pub mod pane;
mod schema;
pub mod terminal;

use files::FileCommand;
use floating::FloatCommand;
use host::HostCommand;
use layout::LayoutCommand;
use navigation::{SessionCommand, TabCommand};
use pane::PaneCommand;
use serde_json::Value;
use terminal::{InvalidScrollCount, TerminalCommand};

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Terminal(TerminalCommand),
    File(FileCommand),
    Float(FloatCommand),
    Layout(LayoutCommand),
    Session(SessionCommand),
    Tab(TabCommand),
    Pane(PaneCommand),
    Host(HostCommand),
}

impl Command {
    /// Only builtins outside the typed families return `Ok(None)`.
    pub fn decode(builtin: Builtin, args: &Value) -> Result<Option<Self>, InvalidScrollCount> {
        if let Some(command) = navigation::decode(builtin, args) {
            return Ok(Some(command));
        }
        if let Some(file) = FileCommand::decode(builtin, args) {
            return Ok(Some(Self::File(file)));
        }
        if let Some(float) = FloatCommand::decode(builtin, args) {
            return Ok(Some(Self::Float(float)));
        }
        if let Some(layout) = LayoutCommand::decode(builtin, args) {
            return Ok(Some(Self::Layout(layout)));
        }
        if let Some(pane) = PaneCommand::decode(builtin, args) {
            return Ok(Some(Self::Pane(pane)));
        }
        if let Some(host) = HostCommand::decode(builtin, args) {
            return Ok(Some(Self::Host(host)));
        }
        Ok(TerminalCommand::decode(builtin, args)?.map(Self::Terminal))
    }
}

macro_rules! builtins {
    ($($variant:ident => $id:literal, $title:literal, [$($key:expr),*];)+) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum Builtin {
            $($variant,)+
        }

        impl Builtin {
            /// Later defaults win when commands share a shortcut.
            pub const ALL: &'static [Self] = &[$(Self::$variant,)+];

            pub const fn id(self) -> &'static str {
                match self {
                    $(Self::$variant => $id,)+
                }
            }

            pub fn from_id(id: &str) -> Option<Self> {
                match id {
                    $($id => Some(Self::$variant),)+
                    _ => None,
                }
            }

            pub const fn title(self) -> &'static str {
                match self {
                    $(Self::$variant => $title,)+
                }
            }

            pub const fn defaults(self) -> &'static [&'static str] {
                match self {
                    $(Self::$variant => &[$($key),*],)+
                }
            }
        }
    };
}

const SCROLL_HOME: &str = if cfg!(target_os = "macos") {
    "cmd+home"
} else {
    "ctrl+shift+home"
};
const SCROLL_END: &str = if cfg!(target_os = "macos") {
    "cmd+end"
} else {
    "ctrl+shift+end"
};

builtins! {
    WindowNew => "client.window.new", "New Window", ["cmd+n"];
    QuickScratchpadToggle => "rexorz.quick_scratchpad.toggle", "Toggle Quick Scratchpad", ["ctrl+shift+[Backquote]"];
    WindowClose => "client.window.close", "Close Window", ["shift+cmd+w"];
    WindowFullscreenToggle => "client.window.fullscreen.toggle", "Toggle Full Screen", ["ctrl+cmd+f"];
    Close => "client.close", "Close", ["cmd+w"];
    Settings => "client.settings", "Settings…", ["cmd+,"];
    Diagnostics => "client.diagnostics", "Rexorz Diagnostics", ["shift+cmd+,"];
    VersionCopy => "client.version.copy", "Copy Version Info", [];
    DebugCopy => "client.debug.copy", "Copy Debug Info", [];
    NoticeDismiss => "client.notice.dismiss", "Dismiss Notice", ["shift+cmd+."];
    ShortcutsCopyAsLua => "client.shortcuts.copy_as_lua", "Copy Shortcuts as Lua", [];
    ConfigCopyPath => "client.config.copy_path", "Copy Config File Path", [];
    ConfigReload => "client.config.reload", "Reload Config", [];
    PaletteToggle => "client.palette.toggle", "Command Palette…", ["shift+cmd+p"];

    SessionNew => "session.new", "New Session", ["shift+cmd+n"];
    SessionSwitch => "session.switch", "Change Session…", ["cmd+k"];
    SessionSelect => "session.select", "Go to Session", [];
    TargetGoto => "rexorz.target.goto", "Go to Rex Target…", [];
    SessionNext => "session.next", "Next Session", [];
    SessionPrevious => "session.previous", "Previous Session", [];
    SessionBack => "session.back", "Go Back One Session", [];
    SessionRecent => "session.recent", "Go to Recent Session", [];
    SessionRename => "session.rename", "Rename Session", [];
    SessionRefresh => "session.refresh", "Refresh Sessions", ["cmd+r"];
    HostSwitch => "client.host.switch", "Switch Host", [];
    HostAdd => "client.host.add", "Add Remote Host…", [];
    HostEdit => "client.host.edit", "Edit Host…", [];
    HostMoveUp => "client.host.move_up", "Move Host Up", [];
    HostMoveDown => "client.host.move_down", "Move Host Down", [];
    HostRemove => "client.host.remove", "Remove Host…", [];

    TabNew => "client.tab.new", "New Tab", ["cmd+t"];
    TabClose => "client.tab.close", "Close Tab", ["alt+cmd+w"];
    TabRename => "client.tab.rename", "Rename Tab", [];
    TabMove => "client.tab.move", "Move Tab", [];
    TabMoveBackward => "client.tab.move.backward", "Move Tab Backward", ["ctrl+shift+pageup"];
    TabMoveForward => "client.tab.move.forward", "Move Tab Forward", ["ctrl+shift+pagedown"];
    TabCloseOthers => "client.tab.close_others", "Close Other Tabs", [];
    TabNext => "client.tab.next", "Show Next Tab", ["ctrl+tab", "shift+cmd+]"];
    TabPrevious => "client.tab.previous", "Show Previous Tab", ["ctrl+shift+tab", "shift+cmd+["];
    TabGoto => "client.tab.goto", "Go to Tab", [];
    TabBack => "client.tab.back", "Go Back One Tab", [];
    TabBackInSession => "client.tab.back.in_session", "Go Back One Tab in Session", [];
    TabRecent => "client.tab.recent", "Go to Recent Tab", [];
    TabRecentInSession => "client.tab.recent.in_session", "Go to Recent Tab in Session", ["cmd+'"];

    PaneFocusBack => "pane.focus_back", "Go Back One Pane", [];
    PaneFocusBackInTab => "pane.focus_back.in_tab", "Go Back One Pane in Tab", [];
    PaneFocusBackInSession => "pane.focus_back.in_session", "Go Back One Pane in Session", [];
    PaneFocusRecent => "pane.focus_recent", "Go to Recent Pane", [];
    PaneFocusRecentInTab => "pane.focus_recent.in_tab", "Go to Recent Pane in Tab", ["cmd+;"];
    PaneSplit => "pane.split", "Split Pane", [];
    PaneSplitLeft => "pane.split.left", "Split Pane Left", ["shift+cmd+left"];
    PaneSplitRight => "pane.split.right", "Split Pane Right", ["cmd+d", "shift+cmd+right"];
    PaneSplitUp => "pane.split.up", "Split Pane Up", ["shift+cmd+up"];
    PaneSplitDown => "pane.split.down", "Split Pane Down", ["shift+cmd+d", "shift+cmd+down"];
    PaneSplitAuto => "pane.split.auto", "Split Pane Best Fit", ["cmd+enter"];
    PaneFocus => "pane.focus", "Focus Pane", [];
    PaneFocusLeft => "pane.focus.left", "Focus Pane Left", ["alt+cmd+left"];
    PaneFocusRight => "pane.focus.right", "Focus Pane Right", ["alt+cmd+right"];
    PaneFocusUp => "pane.focus.up", "Focus Pane Up", ["alt+cmd+up"];
    PaneFocusDown => "pane.focus.down", "Focus Pane Down", ["alt+cmd+down"];
    PaneFocusNext => "pane.focus_next", "Focus Next Pane", ["cmd+]"];
    PaneFocusPrevious => "pane.focus_previous", "Focus Previous Pane", ["cmd+["];
    PaneZoom => "pane.zoom", "Zoom Pane", ["shift+cmd+enter"];
    PaneFloat => "pane.float", "Float Pane", ["alt+cmd+enter"];
    PaneNewFloating => "pane.new_floating", "New Floating Pane", [];
    LayerLower => "rexorz.layer.lower", "Send Floating Layer to Back", [];
    LayerClose => "rexorz.layer.close", "Close Floating Layer…", [];
    PaneMinimizeFloating => "pane.minimize_floating", "Minimize Floating Window", ["alt+cmd+m"];
    PaneMinimizeAllFloating => "pane.minimize_all_floating", "Minimize Floating Windows", ["alt+shift+cmd+enter"];
    PaneMove => "pane.move", "Move Pane", [];
    PaneMoveLeft => "pane.move.left", "Move Pane Left", ["alt+shift+cmd+left"];
    PaneMoveRight => "pane.move.right", "Move Pane Right", ["alt+shift+cmd+right"];
    PaneMoveUp => "pane.move.up", "Move Pane Up", ["alt+shift+cmd+up"];
    PaneMoveDown => "pane.move.down", "Move Pane Down", ["alt+shift+cmd+down"];
    PaneResize => "pane.resize", "Resize Pane", [];
    PaneClose => "pane.close", "Close Pane", ["cmd+w"];
    PaneCloseOthers => "pane.close_others", "Close Other Panes", [];
    PaneBalance => "pane.balance", "Balance Splits", [];
    PaneMoveToNewTab => "pane.move_to_new_tab", "Move Pane to New Tab", [];
    PaneMoveToTab => "pane.move_to_tab", "Move Pane to Tab…", [];
    PaneSendKey => "pane.send_key", "Send Key", [];
    PromptPrevious => "client.prompt.previous", "Jump to Previous Prompt", ["cmd+up"];
    PromptNext => "client.prompt.next", "Jump to Next Prompt", ["cmd+down"];
    PaneRename => "pane.rename", "Rename Pane", [];

    PaneCopy => "pane.copy", "Copy from Pane", ["cmd+c", "ctrl+c", "ctrl+shift+c"];
    PaneCopyId => "pane.copy_id", "Copy Block ID", [];
    PaneSelectAll => "pane.select_all", "Select All in Pane", [];
    PaneCopyModeEnter => "pane.copy_mode.enter", "Enter Copy Mode", ["shift+cmd+c"];
    PaneCopyModeExit => "pane.copy_mode.exit", "Exit Copy Mode", [];
    PaneCopyModeMove => "pane.copy_mode.move", "Move Copy Mode Cursor", [];
    PaneCopyModeSelect => "pane.copy_mode.select", "Select in Copy Mode", [];
    PaneCopyModeSwapEnds => "pane.copy_mode.swap_ends", "Swap Copy Mode Selection Ends", [];
    PaneCopyModeYank => "pane.copy_mode.yank", "Yank Copy Mode Selection", [];
    PaneCopyModeCopyToLineEnd => "pane.copy_mode.copy_to_line_end", "Yank to End of Line in Copy Mode", [];
    PaneCopyModeSearch => "pane.copy_mode.search", "Search in Copy Mode", [];
    PaneCopyModeSearchAgain => "pane.copy_mode.search_again", "Repeat Copy Mode Search", [];
    PaneCopyModeFind => "pane.copy_mode.find", "Find Character in Copy Mode", [];
    PaneCopyModeFindAgain => "pane.copy_mode.find_again", "Repeat Copy Mode Character Find", [];
    PaneCopyModeCount => "pane.copy_mode.count", "Type Copy Mode Count", [];
    PaneCopyModeOpenLink => "pane.copy_mode.open_link", "Open Link at Copy Mode Cursor", [];
    PaneCopyModePreviewLink => "pane.copy_mode.preview_link", "Preview Link at Copy Mode Cursor", [];
    PanePaste => "pane.paste", "Paste into Pane", ["cmd+v", "ctrl+v", "ctrl+shift+v"];

    FindOpen => "client.find.open", "Find…", ["cmd+f"];
    FindNext => "client.find.next", "Find Next", ["cmd+g"];
    FindPrevious => "client.find.previous", "Find Previous", ["shift+cmd+g"];
    ScrollPageUp => "client.scroll.page_up", "Scroll Page Up", [];
    ScrollPageDown => "client.scroll.page_down", "Scroll Page Down", [];
    ScrollTop => "client.scroll.top", "Scroll to Top", [SCROLL_HOME];
    ScrollBottom => "client.scroll.bottom", "Scroll to Bottom", [SCROLL_END];
    ScrollLines => "client.scroll.lines", "Scroll by Lines", [];
    ScrollPages => "client.scroll.pages", "Scroll by Pages", [];
    SidebarToggle => "client.sidebar.toggle", "Toggle Sidebar", ["cmd+/"];
    TabStyleToggle => "client.tab_style.toggle", "Toggle Toolbar Layout", ["shift+cmd+s"];
    FontIncrease => "client.font.increase", "Increase Font Size", ["shift+cmd+=", "cmd+="];
    FontDecrease => "client.font.decrease", "Decrease Font Size", ["cmd+-"];
    FontReset => "client.font.reset", "Reset Font Size", ["cmd+[Digit0]"];
    ZoomIn => "client.zoom.in", "Zoom In", [];
    ZoomOut => "client.zoom.out", "Zoom Out", [];
    ZoomReset => "client.zoom.reset", "Reset Zoom", [];
    ThemeChange => "client.theme.change", "Change Theme…", [];
    AppearanceSwitchMode => "client.appearance.switch_mode", "Switch Appearance Mode", [];
    ModeEnter => "client.mode.enter", "Enter Mode", [];
    ModeExit => "client.mode.exit", "Exit Mode", [];
    ModeExitAll => "client.mode.exit_all", "Exit All Modes", [];
    KeyForward => "client.key.forward", "Send Key to Server", [];

    ListNext => "client.list.next", "Highlight Next List Row", [];
    ListPrevious => "client.list.previous", "Highlight Previous List Row", [];
    KeyHintsShow => "client.key_hints.show", "Show Key Hints", [];
    QuickTerminalToggle => "client.quick_terminal.toggle", "Toggle Desktop Quick Terminal", [];
    CustomActionRun => "client.custom_action.run", "Run Custom Action", [];
    SettingsCustomActions => "rexorz.settings.custom_actions", "Manage Custom Actions…", [];
    HostOpenInNewWindow => "client.host.open_in_new_window", "Open Host in New Window…", [];
    SessionNewWithLayout => "session.new.with_layout", "New Session with Layout…", [];
    SessionLayoutSaveCurrent => "session.layout.save_current", "Save Current Session as Layout…", [];
    ShellsList => "client.shells.list", "List Shells", [];
    TabNewShell => "client.tab.new.shell", "New Tab with Shell…", [];
    Onboarding => "client.onboarding", "Open Onboarding Session…", [];
    Permissions => "client.permissions", "Grant System Permissions…", [];
    VisibilityToggle => "client.visibility.toggle", "Toggle Visibility", [];
    PairDevice => "client.pair_device", "Pair Device with QR Code…", [];

    UpdateAccept => "client.update.accept", "Install Update", ["shift+cmd+u"];
    UpdateAcceptWhenIdle => "client.update.accept_when_idle", "Relaunch when Idle", ["alt+shift+cmd+u"];
    UpdateCheck => "client.update.check", "Check for Updates in Background", [];
    UpdateStatus => "client.update.status", "Report Update Status", [];
    UpdateInstall => "client.update.install", "Install Update and Relaunch", [];
    UpdateSetAutomation => "client.update.set_automation", "Set Update Automation", [];
    UpdateSetChannel => "client.update.set_channel", "Set Update Channel", [];
    ShortcutsEdit => "client.shortcuts.edit", "Change Shortcut…", [];
    AgentsSetup => "client.agents.setup", "Install Rex for Agents", [];
    ServerRestart => "client.server.restart", "Restart Server…", [];

    SessionNewOnHost => "session.new.on_host", "New Session on Host…", ["alt+shift+cmd+n"];
    SessionClose => "session.close", "Close Session", [];
    SessionUndoClose => "session.undo_close", "Undo Close", ["shift+cmd+t"];
    SessionCollapse => "session.collapse", "Collapse Session", [];
    SessionExpand => "session.expand", "Expand Session", [];
    SessionCollapseOthers => "session.collapse_others", "Collapse Other Sessions", [];
    HostForwardPort => "client.host.forward_port", "Forward Port…", [];
    PaneSplitOnHost => "pane.split.on_host", "Run New Pane on Host…", [];
    HostClosePortForward => "client.host.close_port_forward", "Close Port Forward…", [];
    HostListeningPorts => "client.host.listening_ports", "Show Listening Ports…", [];
    HostConnect => "client.host.connect", "Connect Host…", [];
    HostDisconnect => "client.host.disconnect", "Disconnect Host…", [];

    TabMoveToNewWindow => "client.tab.move_to_new_window", "Move Tab to New Window", [];
    TabMoveToNextSession => "client.tab.move_to_next_session", "Move Tab to Next Session", [];
    TabMoveToPreviousSession => "client.tab.move_to_previous_session", "Move Tab to Previous Session", [];
    TabMoveToSession => "client.tab.move_to_session", "Move Tab to Session…", [];
    NavigateBack => "client.navigate.back", "Navigate Back", ["alt+cmd+["];
    NavigateForward => "client.navigate.forward", "Navigate Forward", ["alt+cmd+]"];
    TabMute => "client.tab.mute", "Mute Tab", [];
    TabUnread => "client.tab.unread", "Mark as Unread", ["alt+cmd+u"];

    PaneGoToDirectory => "pane.go_to_directory", "Go to Directory…", ["shift+cmd+g"];
    PaneGoTo => "pane.go_to", "Go to Anything…", ["cmd+p"];
    PaneViewActivity => "pane.view_activity", "View Activity…", [];
    PaneInsertPath => "pane.insert_path", "Insert Path…", ["ctrl+cmd+i"];
    PaneInsertPhoto => "pane.insert_photo", "Insert Photo…", [];
    ComposerOpen => "client.composer.open", "Compose Input…", ["ctrl+shift+e"];
    PaneInsertFile => "pane.insert_file", "Insert File…", [];
    PaneDownload => "pane.download", "Download File…", [];
    ScratchpadToggle => "client.scratchpad.toggle", "Scratchpads…", [];
    HostDiscover => "client.host.discover", "Discover Rex Server…", [];
    UrlOpen => "client.url.open", "Open URL", [];
    BrowserOpen => "client.browser.open", "Open Browser in Split", [];
    BlockDetach => "rexorz.block.detach", "Detach Pane", [];
    BlockReattach => "rexorz.block.reattach", "Reattach Pane…", [];
    BlockSplit => "rexorz.block.split", "New Plugin Pane", [];
    BrowserSplit => "rexorz.browser.split", "New Browser Split", [];
    QuickLook => "client.quick_look", "Quick Look", ["cmd+y", "ctrl+shift+y"];

    SidebarActivityToggle => "client.sidebar.activity.toggle", "Toggle Activity", ["cmd+."];
    SidebarActivityBySession => "client.sidebar.activity.by_session", "Show Activity by Session", [];
    SidebarActivityByPriority => "client.sidebar.activity.by_priority", "Show Activity by Priority", [];
    SidebarActivityJumpBlocked => "client.sidebar.activity.jump_blocked", "Jump to Oldest Blocked Pane", ["alt+cmd+j"];
    SidebarFilterFocus => "client.sidebar.filter.focus", "Focus Tab Filter", ["alt+cmd+f"];
    ToolbarReveal => "client.toolbar.reveal", "Reveal Toolbar", ["alt+cmd+t"];
    PaneHeaderReveal => "client.pane_header.reveal", "Reveal Pane Header", ["alt+shift+cmd+t"];
    ThemeImport => "client.theme.import", "Import Theme File", [];
    ThemeSetColor => "client.theme.set_color", "Set Active Theme Color", [];
}

impl Builtin {
    /// Binding-only commands need a key event, arguments, or an active mode.
    pub const fn in_palette(self) -> bool {
        !matches!(
            self,
            Self::SessionSelect
                | Self::CustomActionRun
                | Self::UrlOpen
                | Self::ThemeSetColor
                | Self::TabGoto
                | Self::TabMove
                | Self::PaneSplit
                | Self::PaneFocus
                | Self::PaneMove
                | Self::PaneResize
                | Self::KeyForward
                | Self::KeyHintsShow
                | Self::ListNext
                | Self::ListPrevious
                | Self::PaletteToggle
                | Self::ModeEnter
                | Self::ModeExit
                | Self::ModeExitAll
                | Self::PaneCopyModeExit
                | Self::PaneCopyModeMove
                | Self::PaneCopyModeSelect
                | Self::PaneCopyModeSwapEnds
                | Self::PaneCopyModeYank
                | Self::PaneCopyModeCopyToLineEnd
                | Self::PaneCopyModeSearch
                | Self::PaneCopyModeSearchAgain
                | Self::PaneCopyModeFind
                | Self::PaneCopyModeFindAgain
                | Self::PaneCopyModeCount
                | Self::PaneCopyModeOpenLink
                | Self::PaneCopyModePreviewLink
        )
    }

    /// Rex can also opt individual actions into key repeat.
    pub const fn repeats(self) -> bool {
        matches!(
            self,
            Self::KeyForward
                | Self::PaneCopyModeMove
                | Self::PaneResize
                | Self::ScrollPageUp
                | Self::ScrollPageDown
                | Self::ScrollLines
                | Self::ScrollPages
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{Builtin, Command, FileCommand, InvalidScrollCount, TerminalCommand};
    use serde_json::Value;

    #[test]
    fn decode_keeps_rejected_counts_out_of_unhandled_actions() {
        let decode = |builtin| Command::decode(builtin, &Value::Null);
        assert_eq!(decode(Builtin::ScrollLines), Err(InvalidScrollCount));
        assert_eq!(decode(Builtin::WindowNew), Ok(None));
        assert_eq!(
            decode(Builtin::FindOpen),
            Ok(Some(Command::Terminal(TerminalCommand::FindOpen)))
        );
        assert_eq!(
            decode(Builtin::QuickLook),
            Ok(Some(Command::File(FileCommand::QuickLook)))
        );
    }

    #[test]
    fn palette_only_exposes_enter_copy_mode_among_mode_commands() {
        let visible: Vec<_> = Builtin::ALL
            .iter()
            .copied()
            .filter(|command| {
                let id = command.id();
                id.starts_with("pane.copy_mode.") || id.starts_with("client.mode.")
            })
            .filter(|command| command.in_palette())
            .collect();
        assert_eq!(visible, [Builtin::PaneCopyModeEnter]);
    }

    #[test]
    fn ids_round_trip() {
        for &command in Builtin::ALL {
            assert_eq!(Builtin::from_id(command.id()), Some(command));
        }
        assert_eq!(Builtin::from_id("plugin.action"), None);
    }

    #[test]
    fn pane_close_takes_precedence_over_contextual_close() {
        let close: Vec<_> = Builtin::ALL
            .iter()
            .copied()
            .filter(|command| command.defaults().contains(&"cmd+w"))
            .collect();
        assert_eq!(close, [Builtin::Close, Builtin::PaneClose]);
    }
}
