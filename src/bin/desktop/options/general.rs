use super::{Kind::*, Spec};

pub(crate) const DEVELOPER: &str = "client.setting.developer.mode.enabled";
pub(crate) const QUICK_SWITCHER: &str = "client.setting.developer.experimental.new_quick_switcher";

pub(crate) const SPECS: &[Spec] = &[
    Spec::new(DEVELOPER, "Developer Mode", Bool(false)),
    Spec::new(QUICK_SWITCHER, "New Quick Switcher", Bool(false)),
];
