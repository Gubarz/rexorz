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
            Strings(v) => json!(v),
        }
    }

    pub fn schema(&self) -> Value {
        use Kind::*;
        let value = match self.kind {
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
