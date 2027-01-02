use super::{
    Kind::{Bool, Choice, Text},
    Spec,
};
pub const AGENT: &str = "client.setting.remote_hosts.ssh.agent";
pub const CUSTOM: &str = "client.setting.remote_hosts.ssh.custom_path";
pub const WARM_BACKGROUND_PANES: &str = "client.setting.remote_hosts.background_panes.warm";
pub const SUPERLOGICAL_NETWORKING: &str =
    "client.setting.developer.experimental.superlogical_networking";
pub(super) const SPECS: &[Spec] = &[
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
    Spec::new(
        SUPERLOGICAL_NETWORKING,
        "Use Superlogical Networking for Pairing",
        Bool(true),
    ),
    Spec::new(CUSTOM, "SSH Agent Socket", Text("")),
    Spec::new(
        WARM_BACKGROUND_PANES,
        "Keep background host panes warm",
        Bool(true),
    ),
];
