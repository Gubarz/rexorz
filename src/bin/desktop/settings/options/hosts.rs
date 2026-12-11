use super::{Kind::*, Spec};
pub(crate) const AGENT: &str = "client.setting.remote_hosts.ssh.agent";
pub(crate) const CUSTOM: &str = "client.setting.remote_hosts.ssh.custom_path";
pub(crate) const WARM_BACKGROUND_PANES: &str = "client.setting.remote_hosts.background_panes.warm";
pub(crate) const SPECS: &[Spec] = &[
    Spec::new(
        AGENT,
        "SSH Agent",
        Choice(
            &[
                "System",
                "1Password",
                "Bitwarden",
                "GnuPG",
                "YubiKey Agent",
                "Custom",
            ],
            "System",
        ),
    ),
    Spec::new(CUSTOM, "SSH Agent Socket", Text("")),
    Spec::new(
        WARM_BACKGROUND_PANES,
        "Keep background host panes warm",
        Bool(true),
    ),
];
