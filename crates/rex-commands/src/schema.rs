use crate::Builtin;
use serde_json::{Value, json};

impl Builtin {
    /// Static Rex argument schema. Context-dependent schemas stay with their provider.
    pub fn schema(self) -> Option<Value> {
        let (properties, required): (Value, &[&str]) = match self {
            Self::CustomActionRun => (
                json!({
                    "id":{"type":"string"}, "title":{"type":"string"}, "label":{"type":["string","null"]},
                    "placement":{"type":"object"}, "command":{"type":"array","items":{"type":"string"}},
                    "shell":{"type":"string"}, "cwd":{}, "capture":{"type":"string"}, "template":{"type":["string","null"]},
                    "target":{}, "paste_mode":{"type":"string"}, "submit":{"type":"boolean"},
                    "trim_trailing_newline":{"type":"boolean"}, "on_nonzero_exit":{"type":"string"}
                }),
                &["id"],
            ),
            Self::BlockSplit => (
                json!({"flavor":{"type":"string"},"options":{"type":"object"}}),
                &["flavor"],
            ),
            Self::TabNewShell => (json!({"shell":{"type":"string","minLength":1}}), &[]),
            Self::UrlOpen => (
                json!({
                    "url": {"type": "string", "minLength": 1},
                    "forward": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["host", "port"],
                        "properties": {
                            "host": {"type": "string", "minLength": 1},
                            "port": {"type": "integer", "minimum": 1, "maximum": 65535}
                        }
                    }
                }),
                &["url"],
            ),
            Self::PaneSendKey => (json!({"key":{"type":"string","minLength":1}}), &["key"]),
            Self::ScratchpadToggle => (json!({"name":{"type":"string","minLength":1}}), &[]),
            Self::ThemeSetColor => (
                json!({
                    "slot": {
                        "type": ["string", "integer"],
                        "description": "foreground, background, cursor, cursor_text, selection_foreground, selection_background, a palette index (0–255), or application_background, application_panel, application_field, application_text, application_muted, application_line, application_selected, application_hover, application_accent.",
                        "minimum": 0, "maximum": 255
                    },
                    "color": {"type":"string","description":"RGB hex color, for example #FF69B4.","pattern":"^#?[0-9a-fA-F]{6}$"}
                }),
                &["slot", "color"],
            ),
            Self::PaneGoToDirectory | Self::PaneInsertPath | Self::PaneDownload => {
                (json!({"path":{"type":"string","minLength":1}}), &[])
            }
            Self::PaneInsertFile | Self::PaneInsertPhoto => (
                json!({"paths":{"type":"array","minItems":1,"items":{"type":"string"}}}),
                &[],
            ),
            Self::SessionNew | Self::SessionNewWithLayout => {
                (json!({"layout":{"type":"string","minLength":1}}), &[])
            }
            Self::SessionLayoutSaveCurrent => (
                json!({"name":{"type":"string","minLength":1},"include_cwd":{"type":"boolean"}}),
                &[],
            ),
            Self::SessionNewOnHost => (
                json!({"host":{"type":"string"},"local":{"type":"boolean"},"layout":{"type":"string","minLength":1}}),
                &[],
            ),
            Self::HostSwitch | Self::HostConnect | Self::HostOpenInNewWindow => (
                json!({"host":{"type":"string"},"local":{"type":"boolean"},"read_only":{"type":"boolean"}}),
                &[],
            ),
            Self::PaneSplitOnHost => (
                json!({"host":{"type":"string"},"direction":{"type":"string","enum":["left","right","up","down"]}}),
                &[],
            ),
            Self::HostDisconnect => (json!({"host":{"type":"string"}}), &[]),
            Self::HostForwardPort => (
                json!({"target":{"type":"string"},"local_port":{"type":"integer","minimum":0,"maximum":65535},"close":{"type":"string"}}),
                &[],
            ),
            Self::TabMove => (
                json!({"direction":{"type":"string","enum":["backward","forward"]}}),
                &["direction"],
            ),
            Self::TabMoveToSession => (
                json!({"session_id":{"type":"string"},"window_id":{"type":"string"},"to_session_id":{"type":"string"}}),
                &[],
            ),
            Self::TabGoto => (json!({"index":{"type":"integer"}}), &["index"]),
            Self::PaneMove => (
                json!({"direction":{"type":"string","enum":["left","right","up","down"]},"wrap":{"type":"boolean"}}),
                &["direction"],
            ),
            Self::PaneResize => (
                json!({"direction":{"type":"string","enum":["left","right","up","down"]},"amount":{"type":"number"}}),
                &["direction"],
            ),
            Self::SessionSelect => (json!({"session_id":{"type":"string"}}), &["session_id"]),
            Self::PaneFocus | Self::PaneSplit => (
                json!({"direction":{"type":"string","enum":["left","right","up","down"]}}),
                &["direction"],
            ),
            Self::ModeEnter => (
                json!({"name":{"type":"string"},"once":{"type":"boolean"},"replace":{"type":"boolean"}}),
                &["name"],
            ),
            Self::ScrollLines => (
                json!({"count":{"type":"integer","description":"Rows to scroll. Negative counts scroll toward older output."}}),
                &["count"],
            ),
            Self::ScrollPages => (
                json!({"count":{"type":"number","description":"Pages to scroll. Fractions are allowed and negative counts scroll toward older output."}}),
                &["count"],
            ),
            Self::PaneCopyModeMove => (
                json!({"motion":{"type":"string"},"count":{"type":"integer","minimum":1},"extend":{"type":"boolean"}}),
                &["motion"],
            ),
            Self::PaneCopyModeSelect => (
                json!({"mode":{"type":"string","enum":["char","line","block"]}}),
                &["mode"],
            ),
            Self::PaneCopyModeSearch | Self::PaneCopyModeFind => (
                json!({"direction":{"type":"string","enum":["forward","backward"]},"till":{"type":"boolean"}}),
                &["direction"],
            ),
            Self::PaneCopyModeSearchAgain | Self::PaneCopyModeFindAgain => (
                json!({"direction":{"type":"string","enum":["same","opposite"]}}),
                &[],
            ),
            Self::PaneCopyModeCount => (
                json!({"digit":{"type":"integer","minimum":0,"maximum":9}}),
                &["digit"],
            ),
            _ => return None,
        };
        Some(json!({"type":"object","properties":properties,"required":required}))
    }
}

#[cfg(test)]
mod tests {
    use crate::Builtin;
    use serde_json::json;

    #[test]
    fn distinguishes_line_and_fractional_page_counts() {
        for (command, kind) in [
            (Builtin::ScrollLines, "integer"),
            (Builtin::ScrollPages, "number"),
        ] {
            let schema = command.schema();
            assert_eq!(
                schema.as_ref().map(|s| &s["required"]),
                Some(&json!(["count"]))
            );
            assert_eq!(
                schema.as_ref().map(|s| &s["properties"]["count"]["type"]),
                Some(&json!(kind))
            );
        }
    }

    #[test]
    fn optional_arguments_keep_an_empty_required_list() {
        assert_eq!(
            Builtin::PaneDownload.schema(),
            Some(json!({
                "type":"object", "properties":{"path":{"type":"string","minLength":1}}, "required":[]
            }))
        );
        assert_eq!(Builtin::ThemeImport.schema(), None);
    }
}
