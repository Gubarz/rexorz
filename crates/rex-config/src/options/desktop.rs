use super::{
    Kind::{Bool, Choice, Integer, Text},
    Spec,
};

pub const ICON_VISIBILITY: &str = "client.setting.interface.app_icon.show_app_icon";
pub const ICON_SELECTION: &str = "client.setting.interface.app_icon.selection";
pub const SHOW_WINDOW: &str = "client.setting.interface.launch.show_window";
#[cfg(target_os = "linux")]
pub const OPEN_AT_LOGIN: &str = "client.setting.general.startup.open_at_login";
pub const RESTORE_WINDOWS: &str = "client.setting.interface.launch.restore_windows";
#[cfg(target_os = "linux")]
pub const QUICK_SHORTCUT: &str = "client.setting.interface.quick_terminal.desktop_shortcut";
pub const QUICK_HOST: &str = "client.setting.interface.quick_terminal.host";
pub const QUICK_DISPLAY: &str = "client.setting.interface.quick_terminal.display";
pub const QUICK_STYLE: &str = "client.setting.interface.quick_terminal.style";
pub const QUICK_DENSITY: &str = "client.setting.interface.quick_terminal.density";
pub const QUICK_OPACITY: &str = "client.setting.interface.quick_terminal.opacity";
pub const QUICK_HEADER: &str = "client.setting.interface.quick_terminal.toolbar";
pub const QUICK_EDGE: &str = "client.setting.interface.quick_terminal.edge";
pub const QUICK_WIDTH: &str = "client.setting.interface.quick_terminal.width";
pub const QUICK_HEIGHT: &str = "client.setting.interface.quick_terminal.height";
pub const QUICK_HIDE_ON_BLUR: &str = "client.setting.interface.quick_terminal.hide_on_blur";
pub const LINKS: &str = "client.setting.terminal.links.custom_schemes";
pub const RECENTS: &str = "client.setting.terminal.path_browser.recent_paths";

pub(super) const SPECS: &[Spec] = &[
    Spec::new(
        ICON_SELECTION,
        "App Icon",
        Choice(&["fossil", "ember", "iris"], "fossil"),
    ),
    Spec::new(
        ICON_VISIBILITY,
        "Show App Icon",
        Choice(
            &["dockAndMenuBar", "dockOnly", "menuBarOnly"],
            "dockAndMenuBar",
        ),
    ),
    Spec::new(
        QUICK_STYLE,
        "Quick Terminal Style",
        Choice(&["inherit", "custom"], "inherit"),
    ),
    Spec::new(
        QUICK_DENSITY,
        "Quick Terminal Pane Style",
        Choice(&["comfortable", "compact"], "comfortable"),
    ),
    Spec::new(
        QUICK_OPACITY,
        "Quick Terminal Opacity (%)",
        Integer(0, 100, 90),
    ),
    Spec::new(
        QUICK_HEADER,
        "Quick Terminal Pane Header",
        Choice(&["always", "onHeaderHover", "never"], "onHeaderHover"),
    ),
    #[cfg(target_os = "linux")]
    Spec::new(OPEN_AT_LOGIN, "Open Rexorz at Login", Bool(false)),
    Spec::new(SHOW_WINDOW, "Show Window on Launch", Bool(true)),
    Spec::new(RESTORE_WINDOWS, "Restore Windows on Launch", Bool(true)),
    Spec::new(
        QUICK_DISPLAY,
        "Quick Terminal Display (0 for active)",
        Integer(0, 32, 0),
    ),
    #[cfg(target_os = "linux")]
    Spec::new(QUICK_SHORTCUT, "Register Desktop Shortcut", Bool(false)),
    Spec::new(
        QUICK_HOST,
        "Quick Terminal Host (blank for local)",
        Text(""),
    ),
    Spec::new(
        QUICK_EDGE,
        "Pin Quick Terminal to Edge",
        Choice(&["top", "bottom", "left", "right"], "top"),
    ),
    Spec::new(
        QUICK_WIDTH,
        "Quick Terminal Width (%)",
        Integer(25, 100, 85),
    ),
    Spec::new(
        QUICK_HEIGHT,
        "Quick Terminal Height (%)",
        Integer(20, 100, 45),
    ),
    Spec::new(
        QUICK_HIDE_ON_BLUR,
        "Hide Quick Terminal on Focus Loss",
        Bool(true),
    ),
    Spec::new(
        LINKS,
        "Links That Open Apps",
        Choice(&["ask", "always", "never"], "ask"),
    ),
    Spec::new(RECENTS, "Show Recently Used Paths", Bool(true)),
];

pub fn general_section(id: &str) -> Option<&'static str> {
    match id {
        #[cfg(target_os = "linux")]
        super::general::CHECK_INTERVAL => Some("Updates"),
        super::general::CLIENT_LABEL | super::general::REMOTE_CONTROL => Some("Client Info"),
        ICON_SELECTION | ICON_VISIBILITY => Some("App Icon"),
        #[cfg(target_os = "linux")]
        OPEN_AT_LOGIN => Some("Launch"),
        SHOW_WINDOW | RESTORE_WINDOWS => Some("Launch"),
        _ => None,
    }
}
