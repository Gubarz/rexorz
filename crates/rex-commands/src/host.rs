//! Host selection, session creation and port forwarding.

use crate::{Builtin, direction::Direction};
use rex_config::hosts::SavedHost;
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub enum HostTarget {
    Local,
    // Keep a saved profile out of the inline size of every keyboard command.
    Saved(Box<SavedHost>),
    Address(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OpenMode {
    Switch,
    Connect,
    NewWindow,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ForwardCommand {
    Picker,
    New,
    Close(Option<String>),
    Open {
        target: Option<String>,
        local_port: Result<Option<u16>, &'static str>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum HostCommand {
    Add,
    Discover,
    Edit,
    Move {
        down: bool,
    },
    Remove(Option<String>),
    Open {
        mode: OpenMode,
        target: Option<HostTarget>,
        read_only: Option<bool>,
    },
    ChooseDisconnect,
    Disconnect {
        host_id: Option<u64>,
        host: Option<String>,
    },
    ChooseSessionHost,
    NewSession {
        target: Result<HostTarget, String>,
        layout: Option<String>,
    },
    Split {
        host: Option<String>,
        direction: Direction,
    },
    Forward(ForwardCommand),
    ClosePortForward,
    ListeningPorts,
    PairDevice,
    RestartServer,
}

impl HostCommand {
    /// Other requirements such as an attached session are checked by the workspace.
    pub fn allowed_in_read_only(&self) -> bool {
        matches!(
            self,
            Self::Add
                | Self::Discover
                | Self::Edit
                | Self::Move { .. }
                | Self::Remove(_)
                | Self::Open { .. }
                | Self::ChooseDisconnect
                | Self::Disconnect { .. }
                | Self::ClosePortForward
                | Self::ListeningPorts
        )
    }

    pub fn decode(action: Builtin, args: &Value) -> Option<Self> {
        Some(match action {
            Builtin::HostAdd => Self::Add,
            Builtin::HostDiscover => Self::Discover,
            Builtin::HostEdit => Self::Edit,
            Builtin::HostMoveUp | Builtin::HostMoveDown => Self::Move {
                down: action == Builtin::HostMoveDown,
            },
            Builtin::HostRemove => Self::Remove(args["host"].as_str().map(str::to_owned)),
            Builtin::HostSwitch | Builtin::HostConnect | Builtin::HostOpenInNewWindow => {
                let mode = match action {
                    Builtin::HostConnect => OpenMode::Connect,
                    Builtin::HostOpenInNewWindow => OpenMode::NewWindow,
                    _ => OpenMode::Switch,
                };
                // Opening a host falls back to the address or picker on stale saved data.
                let target = if args["local"] == true {
                    Some(HostTarget::Local)
                } else if let Some(host) = args
                    .get("saved_host")
                    .and_then(|value| SavedHost::deserialize(value).ok())
                {
                    Some(HostTarget::Saved(Box::new(host)))
                } else {
                    args["host"]
                        .as_str()
                        .map(|s| HostTarget::Address(s.to_owned()))
                };
                Self::Open {
                    mode,
                    target,
                    read_only: args["read_only"].as_bool(),
                }
            }
            Builtin::HostDisconnect
                if args.get("host_id").is_none() && args.get("host").is_none() =>
            {
                Self::ChooseDisconnect
            }
            Builtin::HostDisconnect => Self::Disconnect {
                host_id: args["host_id"].as_u64(),
                host: args["host"].as_str().map(str::to_owned),
            },
            Builtin::SessionNewOnHost => {
                // Creation reports an explicitly invalid destination to the requester.
                let target = if args["local"] == true {
                    Ok(HostTarget::Local)
                } else if let Some(value) = args.get("saved_host") {
                    SavedHost::deserialize(value)
                        .map(Box::new)
                        .map(HostTarget::Saved)
                        .map_err(|e| e.to_string())
                } else if let Some(host) = args.get("host") {
                    host.as_str()
                        .map(|s| HostTarget::Address(s.to_owned()))
                        .ok_or_else(|| "Choose a remote host".to_owned())
                } else {
                    return Some(Self::ChooseSessionHost);
                };
                Self::NewSession {
                    target,
                    layout: args["layout"].as_str().map(str::to_owned),
                }
            }
            Builtin::PaneSplitOnHost => Self::Split {
                host: args["host"].as_str().map(str::to_owned),
                direction: args["direction"]
                    .as_str()
                    .and_then(Direction::parse)
                    .unwrap_or(Direction::Right),
            },
            Builtin::HostForwardPort => Self::Forward(ForwardCommand::decode(args)),
            Builtin::HostClosePortForward => Self::ClosePortForward,
            Builtin::HostListeningPorts => Self::ListeningPorts,
            Builtin::PairDevice => Self::PairDevice,
            Builtin::ServerRestart => Self::RestartServer,
            _ => return None,
        })
    }
}

impl ForwardCommand {
    fn decode(args: &Value) -> Self {
        if args["new"] == true {
            return Self::New;
        }
        if let Some(close) = args.get("close") {
            return Self::Close(close.as_str().map(str::to_owned));
        }
        let Some(target) = args.get("target") else {
            return Self::Picker;
        };
        Self::Open {
            target: target.as_str().map(str::to_owned),
            local_port: args
                .get("local_port")
                .map(|v| {
                    v.as_u64()
                        .and_then(|p| u16::try_from(p).ok())
                        .ok_or("Local port must be between 0 and 65535")
                })
                .transpose(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Builtin, Direction, ForwardCommand, HostCommand, HostTarget, OpenMode};
    use crate::{Command, layout::LayoutCommand};
    use serde_json::{Value, json};

    #[test]
    fn host_commands_fit_the_existing_inline_command_size() {
        assert!(size_of::<HostCommand>() <= size_of::<LayoutCommand>());
    }

    #[test]
    fn host_builtins_stay_in_the_typed_dispatcher_even_with_bad_arguments() {
        for &builtin in Builtin::ALL {
            if builtin.id().starts_with("client.host.")
                || matches!(
                    builtin,
                    Builtin::SessionNewOnHost
                        | Builtin::PaneSplitOnHost
                        | Builtin::PairDevice
                        | Builtin::ServerRestart
                )
            {
                let args =
                    json!({"host": false, "saved_host": null, "target": [], "local_port": -1});
                assert!(
                    matches!(Command::decode(builtin, &args), Ok(Some(Command::Host(_)))),
                    "{builtin:?}"
                );
            }
        }
    }

    #[test]
    fn opening_prefers_local_then_saved_then_address_and_preserves_read_only_override() {
        let saved = json!({"id":"id", "label":"label", "endpoints":["ssh://remote"]});
        let mut args = json!({"saved_host":saved, "host":"fallback", "read_only":false});
        assert!(matches!(
            HostCommand::decode(Builtin::HostConnect, &args),
            Some(HostCommand::Open {
                target: Some(HostTarget::Saved(host)),
                mode: OpenMode::Connect,
                read_only: Some(false),
            }) if host.label == "label"
        ));
        args["local"] = true.into();
        assert_eq!(
            HostCommand::decode(Builtin::HostOpenInNewWindow, &args),
            Some(HostCommand::Open {
                target: Some(HostTarget::Local),
                mode: OpenMode::NewWindow,
                read_only: Some(false)
            })
        );
        let broken = json!({"saved_host":null, "host":"fallback"});
        assert_eq!(
            HostCommand::decode(Builtin::HostSwitch, &broken),
            Some(HostCommand::Open {
                target: Some(HostTarget::Address("fallback".into())),
                mode: OpenMode::Switch,
                read_only: None
            })
        );
        let invalid = serde_json::from_value::<super::SavedHost>(Value::Null).err();
        assert!(matches!(
            HostCommand::decode(Builtin::SessionNewOnHost, &broken),
            Some(HostCommand::NewSession { target: Err(message), .. })
                if invalid.is_some_and(|err| err.to_string() == message)
        ));
    }

    #[test]
    fn absent_selectors_prompt_but_invalid_selectors_still_request_an_action() {
        assert_eq!(
            HostCommand::decode(Builtin::HostDisconnect, &Value::Null),
            Some(HostCommand::ChooseDisconnect)
        );
        assert_eq!(
            HostCommand::decode(Builtin::HostDisconnect, &json!({"host_id":null})),
            Some(HostCommand::Disconnect {
                host_id: None,
                host: None
            })
        );
        assert_eq!(
            HostCommand::decode(Builtin::SessionNewOnHost, &json!({"layout":"fixture"})),
            Some(HostCommand::ChooseSessionHost)
        );
        assert_eq!(
            HostCommand::decode(Builtin::SessionNewOnHost, &json!({"host":null})),
            Some(HostCommand::NewSession {
                target: Err("Choose a remote host".into()),
                layout: None
            })
        );
        assert_eq!(
            HostCommand::decode(
                Builtin::PaneSplitOnHost,
                &json!({"host":"demo","direction":"other"})
            ),
            Some(HostCommand::Split {
                host: Some("demo".into()),
                direction: Direction::Right
            })
        );
    }

    #[test]
    fn forward_preserves_picker_and_close_precedence_and_allows_ephemeral_ports() {
        assert_eq!(
            ForwardCommand::decode(&json!({"new":true,"close":"existing"})),
            ForwardCommand::New
        );
        assert_eq!(
            ForwardCommand::decode(&json!({"close":null,"target":"1234"})),
            ForwardCommand::Close(None)
        );
        assert_eq!(
            ForwardCommand::decode(&json!({"local_port":42})),
            ForwardCommand::Picker
        );
        for port in [0, u16::MAX] {
            assert_eq!(
                ForwardCommand::decode(&json!({"target":"1234","local_port":port})),
                ForwardCommand::Open {
                    target: Some("1234".into()),
                    local_port: Ok(Some(port))
                }
            );
        }
        for port in [Value::Null, json!(-1), json!(65536)] {
            assert_eq!(
                ForwardCommand::decode(&json!({"target":"1234","local_port":port})),
                ForwardCommand::Open {
                    target: Some("1234".into()),
                    local_port: Err("Local port must be between 0 and 65535")
                }
            );
        }
    }
}
