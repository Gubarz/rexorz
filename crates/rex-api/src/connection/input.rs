//! Terminal input and presentation messages sent over the Rex control connection.

use super::RequestRejected;
use crate::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAction {
    Press,
    Repeat,
    Release,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyInput {
    pub key: String,
    pub action: KeyAction,
    #[serde(default)]
    pub mods: String,
    #[serde(default)]
    pub consumed_mods: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub unshifted_codepoint: u32,
    #[serde(default)]
    pub composing: bool,
}

impl KeyInput {
    pub fn press(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            action: KeyAction::Press,
            mods: String::new(),
            consumed_mods: String::new(),
            text: String::new(),
            unshifted_codepoint: 0,
            composing: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseAction {
    Press,
    Release,
    Motion,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Unknown,
    Left,
    Middle,
    Right,
    Four,
    Five,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PixelPosition {
    pub x: u32,
    pub y: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MouseInput {
    pub action: MouseAction,
    pub button: MouseButton,
    pub buttons: Option<BTreeMap<MouseButton, bool>>,
    pub mods: String,
    pub x: u16,
    pub y: u16,
    pub pixel: Option<PixelPosition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WheelDeltaMode {
    Pixel,
    Line,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WheelInput {
    pub mods: String,
    pub delta_x: f32,
    pub delta_y: f32,
    pub delta_z: f32,
    pub delta_mode: WheelDeltaMode,
    pub x: u16,
    pub y: u16,
    pub pixel: Option<PixelPosition>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeScheme {
    Dark,
    Light,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalTheme {
    pub foreground: String,
    pub background: String,
    pub cursor: String,
    pub scheme: ThemeScheme,
    pub palette: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Key(KeyInput),
    /// Send a synthetic key directly to the block, bypassing Rex key bindings.
    DirectKey(KeyInput),
    KeySequence {
        key: KeyInput,
        prefix: Vec<String>,
    },
    Paste(String),
    ClipboardReply {
        selection: u8,
        text: String,
    },
    Theme(TerminalTheme),
    Mouse(MouseInput),
    Wheel(WheelInput),
    Focus(bool),
    /// Make this viewer's size and theme win over the other viewers of the block.
    /// Send it when the user starts using the terminal here, not on passive layout.
    TakeOwnership,
    Resize {
        cols: u16,
        rows: u16,
        cell_width_px: u32,
        cell_height_px: u32,
    },
}

impl Input {
    /// Whether the viewer must claim the terminal before sending this input.
    pub fn requires_ownership(&self) -> bool {
        matches!(self, Input::Resize { .. } | Input::Theme(_))
    }

    pub(crate) fn into_request(self, session: &str, block: &str) -> Result<(&'static str, Value)> {
        let mut payload = json!({"session_id": session, "block_id": block});
        let event = |kind: &str, fields: Value| {
            (
                "block.event",
                "event",
                json!({"type": kind, "payload": fields}),
            )
        };
        let (method, field, value) = match self {
            Input::Key(key) => ("client.key", "key", serde_json::to_value(key)?),
            Input::DirectKey(key) => event("key", serde_json::to_value(key)?),
            Input::KeySequence { key, prefix } => {
                payload["prefix"] = json!(prefix);
                ("client.key", "key", serde_json::to_value(key)?)
            }
            Input::ClipboardReply { selection, text } => {
                use base64::{Engine as _, engine::general_purpose::STANDARD};
                let target = if selection == b'p' { "p" } else { "c" };
                let encoded = STANDARD.encode(text);
                (
                    "com.superlogical.terminal.write",
                    "args",
                    json!({"data": format!("\x1b]52;{target};{encoded}\x1b\\")}),
                )
            }
            Input::Paste(text) => event("paste", json!({"text": text})),
            Input::Theme(theme) => {
                payload["method"] = json!("set_theme");
                ("block.method", "args", serde_json::to_value(theme)?)
            }
            Input::Mouse(mouse) => event("mouse", serde_json::to_value(mouse)?),
            Input::Wheel(wheel) => event("wheel", serde_json::to_value(wheel)?),
            Input::Focus(focused) => event(
                "focus",
                json!({"action": if focused { "in" } else { "out" }}),
            ),
            Input::TakeOwnership => {
                let mut args = super::ownership_args(session, block);
                args["mode"] = json!("take");
                return Ok(("session.own_block", args));
            }
            Input::Resize {
                cols,
                rows,
                cell_width_px,
                cell_height_px,
            } => {
                if cols == 0
                    || rows == 0
                    || !(1..=65535).contains(&cell_width_px)
                    || !(1..=65535).contains(&cell_height_px)
                {
                    return Err(RequestRejected::local(
                        "bad_request",
                        "Rex terminal dimensions must be in 1..=65535",
                    )
                    .into());
                }
                let args = json!({
                    "columns": cols, "rows": rows,
                    "cell_width_px": cell_width_px, "cell_height_px": cell_height_px,
                });
                payload["method"] = json!("resize");
                ("block.method", "args", args)
            }
        };
        payload[field] = value;
        Ok((method, payload))
    }
}
