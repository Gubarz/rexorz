use super::{Kind::*, Spec};

macro_rules! appearance_settings {
    ($( $key:ident, $path:literal, $title:literal, $kind:expr; )*) => {
        $(pub(crate) const $key: &str = concat!("client.setting.interface.", $path);)*
        pub(crate) const SPECS: &[Spec] = &[$(Spec::new($key, $title, $kind)),*];
    };
}

appearance_settings! {
    STYLE, "appearance.style", "Interface Style", Choice(&["glass", "classic"], "glass");
    TINT, "appearance.tint", "Tint With Theme", Bool(true);
    GLASS, "appearance.glass", "Translucent Pane Headers", Bool(false);
    BLUR, "appearance.blur", "Blur Background", Bool(true);
    BRIGHTNESS, "appearance.background_brightness", "Backdrop Brightness (%)", Integer(0,200,100);
    SATURATION, "appearance.background_saturation", "Backdrop Saturation (%)", Integer(0,200,100);
    SYSTEM_INACTIVE, "appearance.system_when_inactive", "Use System Appearance When Inactive", Bool(false);
    SPECULAR, "appearance.specular_highlights", "Specular Highlights", Bool(false);
    WINDOW_OPACITY, "appearance.window_opacity", "Window Background Opacity", Integer(0,100,92);
    PANE_OPACITY, "appearance.pane_opacity", "Terminal Background Opacity", Integer(0,100,77);
    TOOLBAR, "toolbar.auto_hide_toolbar", "Toolbar Behavior", Choice(&["always", "onHover", "never"], "always");
    TAB_HINTS, "tab_behavior.show_shortcut_hints", "Show Tab Shortcuts While Holding Modifiers", Bool(true);
    TAB_HINT_DELAY, "tab_behavior.shortcut_delay_ms", "Tab Shortcut Delay (ms)", Integer(0, 3000, 350);
    HIDE_SINGLE_TAB, "tab_behavior.hide_single_tab", "Hide Tab Bar When There Is Only One Tab", Bool(false);
    VIM_LIST, "keyboard_trackpad.vim_list_motions", "Vim Motions in List Search Fields", Bool(false);
    FILL, "tab_behavior.fill", "Tabs Fill Available Space", Bool(false);
    GO_TO_TAB_CURRENT_SESSION, "tab_behavior.go_to_tab_current_session", "Keep Go to Tab in the Current Session", Bool(false);
    LAST_TAB, "tab_closing.last_tab", "Closing Last Tab", Choice(&["close_session", "keep_session"], "keep_session");
    ICON_COLOR, "tabs.color", "Use Color for Tab Icons", Choice(&["always", "activePanes", "activeTabs", "never"], "always");
    SHELL_ICON, "tabs.shell_icon_theme", "Shell Icon Theme", Choice(&["default", "theme", "accent"], "default");
    CONFIRM_PANES, "confirm_close.panes", "Ask Before Closing Active Panes and Tabs", Bool(true);
    CONFIRM_WINDOW, "confirm_close.window", "Ask Before Closing a Busy Window", Bool(true);
    CONFIRM_SESSION, "confirm_close.session", "Ask Before Closing a Session", Bool(true);
    UNDO_CLOSE_ENABLED, "undo_close.enabled", "Enable Undo Close", Bool(true);
    UNDO_CLOSE_SECONDS, "undo_close.seconds", "Undo Close Time Limit (seconds)", Integer(1, rex_api::workspace::MAX_UNDO_CLOSE_SECS as i64, rex_api::workspace::DEFAULT_UNDO_CLOSE_SECS as i64);
    ICON_COUNT, "tabs.count", "Show Tab Icons", Integer(0, 5, 3);
    DENSITY, "panes.density", "Pane Style", Choice(&["comfortable", "compact"], "comfortable");
    HEADERS, "panes.headers", "Pane Header Behavior", Choice(&["always", "onHover", "onHeaderHover", "never"], "always");
    SIDEBAR_SIZE, "window.sidebar_text_size", "Sidebar Text Size", Choice(&["system", "small", "medium", "large"], "system");
    SIDEBAR_STATE, "window.sidebar_state", "Sidebar at Startup", Choice(&["alwaysOpen", "alwaysClosed", "lastState"], "lastState");
    NAVIGATION_BUTTONS, "window.show_history_buttons", "Show Back and Forward Buttons", Bool(false);
    PRESERVE_WIDTH, "window.window_width", "Preserve Width When Resizing Sidebar", Bool(true);
    SIDEBAR_SWIPE, "window.sidebar_swipe", "Use a Gesture to Toggle the Sidebar", Choice(&["swipe", "optionSwipe", "off"], "swipe");
    PADDING_COLOR, "pane_padding.color", "Fill With Program Colors", Choice(&["off", "automatic", "always"], "automatic");
    PROGRAM_HEADER, "pane_padding.program_background", "Include Pane Header", Bool(false);
    BORDER, "active_panes.active_border", "Highlight Active Pane Edges", Bool(false);
    BORDER_COLOR, "active_panes.active_border_color", "Highlight Color", Choice(&["accent","black","red","green","yellow","blue","magenta","cyan","white","brightBlack","brightRed","brightGreen","brightYellow","brightBlue","brightMagenta","brightCyan","brightWhite","foreground"], "accent");
    BORDER_OPACITY, "active_panes.active_border_opacity", "Highlight Opacity", Integer(10,100,100);
    BORDER_ANIMATION, "active_panes.active_border_animation", "Animate Active Pane Highlight", Choice(&["fade","move","off"], "fade");
    FADE, "active_panes.fade", "Fade Inactive Panes", Choice(&["off","surface","content","both"], "both");
    INACTIVE_SURFACE_OPACITY, "inactive_panes.surface_opacity", "Inactive Pane Surface Opacity", Integer(0,100,70);
    INACTIVE_CONTENT_OPACITY, "inactive_panes.content_opacity", "Inactive Pane Content Opacity", Integer(0,100,70);
    INACTIVE_WINDOW, "active_panes.inactive_window", "Fade Panes for Inactive Windows", Bool(false);
    MAX_FPS, "rendering.max_fps", "Max FPS (0 for display refresh rate)", Integer(0,250,0);
    AUTOBALANCE, "splits_focus.autobalance", "Autobalance Splits", Bool(true);
    GESTURES, "gestures.use_gestures", "Use Trackpad Gestures", Bool(true);
    ANIMATION, "animation.style", "Animation Style", Choice(&["snappy","natural","off"], "snappy");
}
