use super::{Kind::*, Spec};

pub(crate) const CLIENT_LABEL: &str = "client.setting.general.client_info.label";
pub(crate) const REMOTE_CONTROL: &str = "client.setting.general.client_info.remote_control";
pub(crate) const DEVELOPER: &str = "client.setting.developer.mode.enabled";
pub(crate) const QUICK_SWITCHER: &str = "client.setting.developer.experimental.new_quick_switcher";
pub(crate) const AGENT_SKILL_ENABLED: &str = "client.setting.general.agent_skills.auto_update";

#[cfg(target_os = "linux")]
pub(crate) const CHECK_INTERVAL: &str = "client.setting.general.updates.check_interval";

pub(crate) const SPECS: &[Spec] = &[
    #[cfg(target_os = "linux")]
    Spec::new(
        CHECK_INTERVAL,
        "Check for Updates",
        Choice(&["hourly", "daily", "weekly", "manual"], "daily"),
    ),
    Spec::new(CLIENT_LABEL, "Client Label", Text("")),
    Spec::new(REMOTE_CONTROL, "Remote Control", Bool(true)),
    Spec::new(DEVELOPER, "Developer Mode", Bool(false)),
    Spec::new(QUICK_SWITCHER, "New Quick Switcher", Bool(false)),
    Spec::new(
        AGENT_SKILL_ENABLED,
        "Automatically Update Rexorz Skill",
        Bool(false),
    ),
];
