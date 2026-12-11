use super::{Kind::*, Spec};

pub(crate) const POSITION: &str = "client.setting.notifications.overview.position";
pub(crate) const TABS: &str = "client.setting.notifications.activity.tab_activity";
pub(crate) const ANIMATE_BLOCKED: &str =
    "client.setting.notifications.activity.animate_blocked_tabs";
pub(crate) const IDLE: &str = "client.setting.notifications.activity.idle_in_activity";
pub(crate) const NATIVE: &str = "client.setting.notifications.activity.system_notifications";
pub(crate) const BADGE: &str = "client.setting.notifications.activity.dock_badge";
pub(crate) const SOUND: &str = "client.setting.notifications.activity.sounds";
pub(crate) const VOLUME: &str = "client.setting.notifications.activity.sound_volume";
pub(crate) const MAX_VOLUME: i64 = 100;
pub(crate) const TERMINAL: &str = "client.setting.notifications.macos.terminal_notifications";
pub(crate) const WORKING: &str = "client.setting.notifications.activity.status_working";
pub(crate) const BLOCKED: &str = "client.setting.notifications.activity.status_blocked";
pub(crate) const ERROR: &str = "client.setting.notifications.activity.status_error";
pub(crate) const DONE: &str = "client.setting.notifications.activity.status_done";
pub(crate) const SPECS: &[Spec] = &[
    Spec::new(
        POSITION,
        "Notification Position",
        Choice(
            &[
                "top-left",
                "top-center",
                "top-right",
                "bottom-left",
                "bottom-center",
                "bottom-right",
            ],
            "bottom-left",
        ),
    ),
    Spec::new(TABS, "Show Activity in Tabs", Bool(true)),
    Spec::new(ANIMATE_BLOCKED, "Animate Blocked Tabs", Bool(true)),
    Spec::new(IDLE, "Include Idle Processes in Activity", Bool(false)),
    Spec::new(NATIVE, "Show System Notifications", Bool(true)),
    Spec::new(BADGE, "Badge Dock Icon", Bool(true)),
    Spec::new(SOUND, "Play Activity Sounds", Bool(false)),
    Spec::new(
        VOLUME,
        "Activity Sound Volume",
        Integer(0, MAX_VOLUME, MAX_VOLUME),
    ),
    Spec::new(WORKING, "Working Status Activity", Bool(true)),
    Spec::new(BLOCKED, "Blocked Status Activity", Bool(true)),
    Spec::new(ERROR, "Error Status Activity", Bool(true)),
    Spec::new(DONE, "Done Status Activity", Bool(true)),
    Spec::new(TERMINAL, "Terminal Notifications", Bool(true)),
];

pub(crate) const CHANNELS: &[(&str, &str)] = &[
    ("tabs", "Show in Tabs"),
    ("system", "Show System Notifications"),
    ("badge", "Badge Dock Icon"),
    ("sound", "Play Sound"),
];

pub(crate) fn is_status(id: &str) -> bool {
    matches!(id, WORKING | BLOCKED | ERROR | DONE)
}
