use super::{Kind::*, Spec};

pub(crate) const ICON_VISIBILITY: &str = "client.setting.interface.app_icon.show_app_icon";
pub(crate) const ICON_SELECTION: &str = "client.setting.interface.app_icon.selection";
pub(crate) const SHOW_WINDOW: &str = "client.setting.interface.launch.show_window";
pub(crate) const RESTORE_WINDOWS: &str = "client.setting.interface.launch.restore_windows";
pub(crate) const LINKS: &str = "client.setting.terminal.links.custom_schemes";
pub(crate) const RECENTS: &str = "client.setting.terminal.path_browser.recent_paths";

pub(crate) const SPECS: &[Spec] = &[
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
    Spec::new(SHOW_WINDOW, "Show Window on Launch", Bool(true)),
    Spec::new(RESTORE_WINDOWS, "Restore Windows on Launch", Bool(true)),
    Spec::new(
        LINKS,
        "Links That Open Apps",
        Choice(&["ask", "always", "never"], "ask"),
    ),
    Spec::new(RECENTS, "Show Recently Used Paths", Bool(true)),
];

pub(crate) fn general_section(id: &str) -> Option<&'static str> {
    match id {
        #[cfg(target_os = "linux")]
        super::general::CHECK_INTERVAL => Some("Updates"),
        ICON_SELECTION | ICON_VISIBILITY => Some("App Icon"),
        SHOW_WINDOW | RESTORE_WINDOWS => Some("Launch"),
        _ => None,
    }
}
