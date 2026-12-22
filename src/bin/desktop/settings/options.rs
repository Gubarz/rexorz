//! Controls shared by Settings, the command palette and Rex's action API.
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub(crate) mod activity;
pub(crate) mod appearance;
pub(crate) mod desktop;
pub(crate) mod general;
pub(crate) mod hosts;
pub(crate) mod terminal;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Kind {
    Bool(bool),
    Choice(&'static [&'static str], &'static str),
    Integer(i64, i64, i64),
    Number(f64, f64, f64),
    Text(&'static str),
    Color(&'static str),
    Strings(&'static [&'static str]),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Spec {
    pub id: &'static str,
    pub title: &'static str,
    pub kind: Kind,
}

pub(crate) fn all() -> impl Iterator<Item = &'static Spec> {
    [
        appearance::SPECS,
        terminal::SPECS,
        activity::SPECS,
        hosts::SPECS,
        general::SPECS,
        desktop::SPECS,
    ]
    .into_iter()
    .flatten()
}

pub(crate) fn find(id: &str) -> Option<&'static Spec> {
    static BY_ID: std::sync::OnceLock<std::collections::HashMap<&str, &Spec>> =
        std::sync::OnceLock::new();
    BY_ID
        .get_or_init(|| all().map(|spec| (spec.id, spec)).collect())
        .get(id)
        .copied()
}

impl Spec {
    pub const fn new(id: &'static str, title: &'static str, kind: Kind) -> Self {
        Self { id, title, kind }
    }

    pub fn group(&self) -> &'static str {
        if desktop::general_section(self.id).is_some() {
            return "general";
        }
        self.id
            .strip_prefix("client.setting.")
            .and_then(|s| s.split('.').next())
            .unwrap_or("")
    }

    pub fn default_value(&self) -> Value {
        use Kind::*;
        match self.kind {
            Bool(v) => json!(v),
            Choice(_, v) | Color(v) | Text(v) => json!(v),
            Integer(_, _, v) => json!(v),
            Number(_, _, v) => json!(v),
            Strings(v) => json!(v),
        }
    }

    fn step(&self) -> Option<f64> {
        match self.id {
            "client.setting.terminal.cursor.interval" => Some(50.),
            "client.setting.terminal.typography.size"
            | "client.setting.interface.pane_padding.horizontal"
            | "client.setting.interface.pane_padding.vertical"
            | terminal::LINE_HEIGHT
            | activity::VOLUME
            | appearance::ICON_COUNT
            | appearance::SIDEBAR_SIZE
            | appearance::BORDER_OPACITY
            | appearance::INACTIVE_CONTENT_OPACITY
            | appearance::INACTIVE_SURFACE_OPACITY => Some(1.),
            _ => None,
        }
    }

    fn toggles(&self) -> bool {
        matches!(
            self.id,
            activity::TABS
                | activity::IDLE
                | activity::NATIVE
                | activity::BADGE
                | activity::SOUND
                | activity::TERMINAL
                | appearance::TINT
                | appearance::FILL
                | appearance::PRESERVE_WIDTH
                | appearance::PROGRAM_HEADER
                | appearance::BORDER
                | appearance::AUTOBALANCE
                | appearance::GESTURES
                | desktop::SHOW_WINDOW
                | "client.setting.interface.splits_focus.focus_follows_mouse"
                | "client.setting.themes.light.extended_palette"
                | "client.setting.themes.dark.extended_palette"
                | terminal::LIGATURES
                | terminal::SYNTHESIZE
                | terminal::SMOOTHING
                | terminal::CONTRAST
                | terminal::PALETTE
                | terminal::DISPLAY_P3
                | "client.setting.terminal.cursor.force"
                | terminal::CURSOR_SHADERS
                | terminal::SEQUENCE_HINTS
                | terminal::SMOOTH_SCROLL
                | terminal::SMOOTH_RESIZE
                | terminal::COPY_ON_SELECT
                | terminal::COPY_ANIMATION
                | terminal::SELECTION_CORNERS
                | desktop::RECENTS
                | terminal::PREFER_GENERATED
                | general::DEVELOPER
                | general::QUICK_SWITCHER
        )
    }

    pub fn action_description(&self) -> &'static str {
        if self.toggles() {
            "Set value to true or false. Omit value to toggle."
        } else if self.step().is_some() {
            "Set value, increase or decrease by a number of steps, or reset to the default. Values are clamped to the setting's range."
        } else {
            "Set value directly or omit it to open the setting."
        }
    }

    pub fn action_value(&self, current: &Value, args: &Value) -> Result<Option<Value>> {
        let value = args.get("value");
        let Some(step) = self.step() else {
            if value.is_none()
                && self.toggles()
                && args.as_object().is_none_or(|args| args.is_empty())
            {
                return Ok(Some(json!(
                    !current
                        .as_bool()
                        .ok_or_else(|| anyhow::anyhow!("Expected a boolean setting"))?
                )));
            }
            return Ok(value.cloned());
        };
        if value.is_none()
            && ["increase", "decrease", "reset"]
                .iter()
                .all(|k| args.get(*k).is_none())
        {
            return Ok(None);
        }
        let base = match args.get("reset") {
            None | Some(Value::Bool(false)) => current,
            Some(Value::Bool(true)) => &self.default_value(),
            _ => anyhow::bail!("reset requires true or false"),
        };
        let number = value
            .unwrap_or(base)
            .as_f64()
            .ok_or_else(|| anyhow::anyhow!("Enter a number"))?;
        let steps = |key: &str| -> Result<f64> {
            match args.get(key) {
                Some(n) => Ok(n
                    .as_i64()
                    .ok_or_else(|| anyhow::anyhow!("{key} requires a whole number"))?
                    as f64),
                None => Ok(0.),
            }
        };
        let result = number + (steps("increase")? - steps("decrease")?) * step;
        Ok(Some(match self.kind {
            Kind::Integer(min, max, _) => {
                json!(result.round().clamp(min as f64, max as f64) as i64)
            }
            Kind::Number(min, max, _) => json!(result.clamp(min, max)),
            _ => anyhow::bail!("Expected a numeric setting"),
        }))
    }

    pub fn schema(&self) -> Value {
        use Kind::*;
        if let Some(step) = self.step() {
            return json!({"type":"object","properties":{
                "value":{"type":"number"},
                "increase":{"type":"integer","description":format!("Raise by steps of {step}.")},
                "decrease":{"type":"integer","description":format!("Lower by steps of {step}.")},
                "reset":{"type":"boolean","description":"Restore the default before applying changes."}
            }});
        }
        let value = match self.kind {
            Number(..) => json!({"type":"number"}),
            Bool(_) => json!({"type":"boolean"}),
            Choice(values, _) => json!({"type": "string", "enum": values}),
            Integer(min, max, _) => json!({"type":"integer","minimum":min,"maximum":max}),
            Text(_) | Color(_) => json!({"type":"string"}),
            Strings(_) => json!({"type":"array","items":{"type":"string"}}),
        };
        json!({"type":"object","properties":{"value":value}})
    }

    pub fn validate(&self, value: &Value) -> Result<()> {
        use Kind::*;
        match self.kind {
            Bool(_) => ensure!(value.is_boolean(), "{} requires true or false", self.title),
            Choice(values, _) => ensure!(
                value.as_str().is_some_and(|v| values.contains(&v)),
                "Choose one of {}",
                values.join(", ")
            ),
            Number(min, max, _) => ensure!(
                value.as_f64().is_some_and(|v| (min..=max).contains(&v)),
                "Enter a number from {min} to {max}"
            ),
            Integer(min, max, _) => ensure!(
                value.as_i64().is_some_and(|v| (min..=max).contains(&v)),
                "Enter a whole number from {min} to {max}"
            ),
            Text(_) => {
                let text = value
                    .as_str()
                    .filter(|s| !s.contains('\0'))
                    .ok_or_else(|| anyhow::anyhow!("Enter text without null characters"))?;
                if self.id == general::CLIENT_LABEL {
                    ensure!(
                        text.trim().len() <= 64 && !text.trim().chars().any(char::is_control),
                        "Client labels must be at most 64 bytes and contain no control characters"
                    );
                }
                terminal::validate_text(self.id, text)?;
            }
            Color(default) => ensure!(
                value
                    .as_str()
                    .is_some_and(|s| (default.is_empty() && s.is_empty())
                        || (s.len() == 7
                            && s.starts_with('#')
                            && s[1..].bytes().all(|c| c.is_ascii_hexdigit()))),
                "Enter a color as #RRGGBB"
            ),
            Strings(_) => ensure!(
                value.as_array().is_some_and(|list| list.iter().all(|v| v
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && !s.contains('\0')))),
                "Enter a list of nonempty strings"
            ),
        }
        Ok(())
    }

    pub fn parse(&self, input: &str) -> Result<Value> {
        use Kind::*;
        let value = match self.kind {
            Bool(_) => json!(input.parse::<bool>()?),
            Integer(..) => json!(input.trim().parse::<i64>()?),
            Number(..) => json!(input.trim().parse::<f64>()?),
            Strings(_) => {
                if input.trim().is_empty() {
                    json!([])
                } else {
                    serde_json::from_str(input)?
                }
            }
            Text(_) | Choice(..) | Color(_) => json!(input),
        };
        self.validate(&value)?;
        Ok(value)
    }
}

pub(crate) fn display_value(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "On".into(),
        Value::Bool(false) => "Off".into(),
        v => v.to_string(),
    }
}

pub(crate) fn choice_label(value: &str) -> String {
    match value {
        "dockAndMenuBar" => return "Dock and Menu Bar".into(),
        "dockOnly" => return "Dock Only".into(),
        "menuBarOnly" => return "Menu Bar Only While No Window Is Open".into(),
        _ => {}
    }
    let mut result = String::new();
    let mut separator = true;
    for c in value.chars() {
        if matches!(c, '_' | '-') {
            separator = true;
        } else {
            if (separator || c.is_uppercase()) && !result.is_empty() {
                result.push(' ');
            }
            if result.is_empty() {
                result.extend(c.to_uppercase());
            } else {
                result.push(c);
            }
            separator = false;
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn settings_actions_toggle_only_documented_booleans() -> Result<()> {
        let mut count = 0;
        for spec in all().chain(crate::config::preferences::controls::all().map(|s| &s.spec)) {
            if spec.toggles() {
                count += 1;
                for enabled in [false, true] {
                    let current = json!(enabled);
                    spec.validate(&current)?;
                    assert_eq!(
                        spec.action_value(&current, &json!({}))?,
                        Some(json!(!enabled)),
                        "{}",
                        spec.id
                    );
                    assert_eq!(
                        spec.action_value(&current, &json!({"value":enabled}))?,
                        Some(current)
                    );
                }
            } else {
                assert_eq!(
                    spec.action_value(&spec.default_value(), &json!({}))?,
                    None,
                    "{}",
                    spec.id
                );
            }
        }
        assert_eq!(count, 35);
        Ok(())
    }

    #[test]
    fn numeric_actions_apply_steps_reset_and_clamp_before_validation() -> Result<()> {
        let mut count = 0;
        for spec in all().chain(crate::config::preferences::controls::all().map(|s| &s.spec)) {
            let Some(step) = spec.step() else { continue };
            count += 1;
            let (min, max) = match spec.kind {
                Kind::Number(min, max, _) => (min, max),
                Kind::Integer(min, max, _) => (min as f64, max as f64),
                _ => anyhow::bail!("{} is not numeric", spec.id),
            };
            let current = json!(min);
            let apply = |args: Value| -> Result<f64> {
                let v = spec
                    .action_value(&current, &args)?
                    .ok_or_else(|| anyhow::anyhow!("unexpected picker"))?;
                spec.validate(&v)?;
                v.as_f64().ok_or_else(|| anyhow::anyhow!("expected number"))
            };
            let schema = spec.schema();
            assert_eq!(schema["properties"]["value"]["type"], "number");
            assert_eq!(schema["properties"]["increase"]["type"], "integer");
            assert_eq!(apply(json!({"increase":2}))?, min + 2. * step);
            assert_eq!(apply(json!({"value":max,"decrease":1}))?, max - step);
            assert_eq!(apply(json!({"value":min-1.}))?, min);
            assert_eq!(apply(json!({"value":max+1.}))?, max);
            assert_eq!(apply(json!({"increase": i64::MAX}))?, max);
            assert_eq!(
                Some(apply(json!({"reset":true}))?),
                spec.default_value().as_f64()
            );
            for invalid in [
                json!({"increase":1.5}),
                json!({"reset":1}),
                json!({"value":"3"}),
            ] {
                assert!(apply(invalid).is_err());
            }
        }
        assert_eq!(count, 11);
        Ok(())
    }

    #[test]
    fn every_new_control_has_one_valid_default_and_enforces_its_wire_type() {
        let mut ids = HashSet::new();
        for spec in all() {
            assert!(ids.insert(spec.id), "duplicated control {}", spec.id);
            assert!(spec.id.starts_with("client.setting."));
            assert!(!spec.title.is_empty());
            assert!(
                spec.validate(&spec.default_value()).is_ok(),
                "invalid default for {}",
                spec.id
            );
            assert!(
                spec.validate(&Value::Null).is_err(),
                "accepted null for {}",
                spec.id
            );
            match spec.kind {
                Kind::Choice(choices, _) => {
                    for choice in choices {
                        assert!(spec.validate(&json!(choice)).is_ok());
                    }
                    assert!(spec.validate(&json!("unknown-value")).is_err());
                }
                Kind::Integer(min, max, _) => {
                    assert!(
                        spec.validate(&json!(min)).is_ok() && spec.validate(&json!(max)).is_ok()
                    );
                    assert!(
                        spec.validate(&json!(min - 1)).is_err()
                            && spec.validate(&json!(max + 1)).is_err()
                    );
                }
                _ => (),
            }
        }
        assert!(!ids.is_empty(), "settings catalog must not be empty");
    }
}
