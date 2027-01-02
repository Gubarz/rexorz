//! Client keymap declarations and resolved bindings in Rex priority order.

use super::{null_vec, queries::entries};
use rex_keys::same_chord;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct KeymapRequest {
    #[serde(
        default,
        deserialize_with = "null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub actions: Vec<ActionDecl>,
    #[serde(
        default,
        deserialize_with = "null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub defaults: Vec<KeymapLayer>,
    #[serde(
        default,
        deserialize_with = "null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub overrides: Vec<KeymapLayer>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct KeymapLayer {
    pub name: String,
    #[serde(
        default,
        deserialize_with = "null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub bindings: Vec<KeyBinding>,
    #[serde(
        default,
        deserialize_with = "null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub removals: Vec<KeyRemoval>,
    #[serde(
        default,
        deserialize_with = "null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub modes: Vec<KeyMode>,
}

impl KeymapRequest {
    /// Resolve the client's own layers offline or when Rex lacks client.keymap.
    pub fn resolve_local(&self) -> ClientKeymap {
        let mut resolved = ClientKeymap {
            actions: self.actions.clone(),
            ..Default::default()
        };
        let mut modes = BTreeMap::<&str, KeyMode>::new();
        for layer in self.defaults.iter().chain(&self.overrides) {
            // Removals apply in order, only to lower layers.
            for removal in &layer.removals {
                resolved
                    .bindings
                    .retain(|binding| !removal.matches(binding));
                if let Some(name) = removal.mode.as_deref()
                    && removal.is_wildcard()
                {
                    if removal.keys.is_empty() {
                        modes.remove(name);
                    } else {
                        // Block fallthrough even if the mode never bound this key.
                        let blocked = &mut modes.entry(name).or_default().blocked;
                        if !blocked
                            .iter()
                            .flatten()
                            .any(|keys| same_chord(keys, &removal.keys))
                        {
                            blocked.push(Some(removal.keys.clone()));
                        }
                    }
                }
            }
            for mode in &layer.modes {
                let current = modes.entry(&mode.name).or_default();
                current.exclusive = mode.exclusive;
                current.blocked.extend_from_slice(&mode.blocked);
            }
            for binding in &layer.bindings {
                if let Some(name) = &binding.mode {
                    modes.entry(name).or_default();
                }
                let mut binding = binding.clone();
                binding.source = Some(layer.name.clone());
                resolved.bindings.push(binding);
            }
        }
        resolved.modes = modes
            .into_iter()
            .map(|(name, mode)| KeyMode {
                name: name.to_owned(),
                ..mode
            })
            .collect();
        resolved.bindings.reverse();
        resolved
    }
}

/// An omitted argument object and an empty one identify the same shortcut.
pub fn shortcut_args(value: &Value) -> &Value {
    if value.as_object().is_some_and(Map::is_empty) {
        &Value::Null
    } else {
        value
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct ClientKeymap {
    #[serde(default, deserialize_with = "entries")]
    pub bindings: Vec<KeyBinding>,
    #[serde(default, deserialize_with = "entries")]
    pub actions: Vec<ActionDecl>,
    #[serde(default, deserialize_with = "entries")]
    pub modes: Vec<KeyMode>,
    #[serde(default, deserialize_with = "entries")]
    pub diagnostics: Vec<KeyDiagnostic>,
    pub config: Option<KeyConfig>,
}

// client.shortcuts.get exports bindings and declarations, including any
// metadata added by a newer server.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct KeyBinding {
    pub keys: Vec<String>,
    pub action: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub args: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub block_type: Option<String>,
    #[serde(flatten)]
    extensions: Map<String, Value>,
}

impl KeyBinding {
    pub fn new(
        action: impl Into<String>,
        keys: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            keys: keys.into_iter().map(Into::into).collect(),
            action: action.into(),
            args: Value::Null,
            mode: None,
            source: None,
            block_type: None,
            extensions: Map::new(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct KeyRemoval {
    #[serde(deserialize_with = "null_vec")]
    pub keys: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub args: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(flatten)]
    extensions: Map<String, Value>,
}

impl From<KeyBinding> for KeyRemoval {
    fn from(binding: KeyBinding) -> Self {
        Self {
            keys: binding.keys,
            action: Some(binding.action),
            args: binding.args,
            mode: binding.mode,
            extensions: binding.extensions,
        }
    }
}

impl KeyRemoval {
    pub fn is_wildcard(&self) -> bool {
        self.action.as_ref().is_none_or(String::is_empty)
    }

    pub fn matches(&self, binding: &KeyBinding) -> bool {
        if self.mode != binding.mode {
            return false;
        }
        if self.keys.is_empty() {
            return self.mode.is_some() && self.is_wildcard();
        }
        (self.is_wildcard()
            || self.action.as_ref() == Some(&binding.action)
                && shortcut_args(&self.args) == shortcut_args(&binding.args))
            && same_chord(&self.keys, &binding.keys)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ActionDecl {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_palette: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub repeats: bool,
    /// The action's argument schema. Individual bindings carry the values.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub args: Value,
    /// This client's effective block keys, including defaults.
    #[serde(
        default,
        deserialize_with = "entries",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub keys: Vec<ActionKey>,
    #[serde(flatten)]
    extensions: Map<String, Value>,
}

impl ActionDecl {
    pub fn client(name: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            kind: Some("client".into()),
            title: Some(title.into()),
            description: None,
            category: None,
            keywords: None,
            source: None,
            no_palette: false,
            repeats: false,
            args: Value::Null,
            keys: Vec::new(),
            extensions: Map::new(),
        }
    }

    pub fn requires_args(&self) -> bool {
        self.args["required"]
            .as_array()
            .is_some_and(|required| !required.is_empty())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ActionKey {
    pub key: String,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub args: Value,
    #[serde(flatten)]
    extensions: Map<String, Value>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct KeyMode {
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exclusive: bool,
    #[serde(
        default,
        deserialize_with = "null_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub blocked: Vec<Option<Vec<String>>>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct KeyConfig {
    pub path: Option<String>,
    pub generation: Option<u64>,
    pub exists: Option<bool>,
    pub instance_id: Option<String>,
    pub hash: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct KeyDiagnostic {
    pub severity: String,
    pub message: String,
    pub source: Option<String>,
    pub action: Option<String>,
    pub key: Option<String>,
    pub mode: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{KeyBinding, KeyRemoval, KeymapRequest};
    use serde_json::{from_value, json, to_value};

    #[test]
    fn wildcard_clears_only_the_matching_lower_chord() -> serde_json::Result<()> {
        let request: KeymapRequest = from_value(json!({
            "defaults":[{"name":"base", "bindings":[
                {"keys":["x"], "action":"a"}, {"keys":["x"], "action":"b", "args":{"n":1}},
                {"keys":["x","y"], "action":"sequence"}, {"mode":"m","keys":["x"], "action":"modal"}
            ]}],
            "overrides":[{"name":"user", "removals":[{"keys":["x"],"extra":1}],
                "bindings":[{"keys":["x"], "action":"replacement"}]}]
        }))?;
        assert_eq!(
            to_value(&request.overrides[0].removals[0])?,
            json!({"keys":["x"],"extra":1})
        );
        let resolved = request.resolve_local();
        let actions: Vec<_> = resolved
            .bindings
            .iter()
            .map(|b| b.action.as_str())
            .collect();
        assert_eq!(actions, ["replacement", "modal", "sequence"]);
        Ok(())
    }

    #[test]
    fn removing_a_mode_clears_its_bindings_and_blocks_in_order() -> serde_json::Result<()> {
        let mut request: KeymapRequest = from_value(json!({
            "defaults":[{"name":"base", "modes":[{"name":"m","exclusive":true}],
                "bindings":[{"keys":["x"],"mode":"m","action":"a"}]}],
            "overrides":[{"name":"user", "removals":[
                {"mode":"m","keys":null}, {"mode":"m","keys":["x"]},
                {"mode":"m","keys":["x"]}
            ],"bindings":[{"mode":"m","keys":["x"],"action":"new"}]}]
        }))?;
        let resolved = request.resolve_local();
        assert_eq!(resolved.bindings.len(), 1);
        assert_eq!(resolved.bindings[0].action, "new");
        assert!(!resolved.modes[0].exclusive);
        assert_eq!(resolved.modes[0].blocked, [Some(vec!["x".to_owned()])]);
        request.overrides[0].bindings.clear();
        request.overrides[0].removals.reverse();
        let cleared = request.resolve_local();
        assert!(cleared.bindings.is_empty() && cleared.modes.is_empty());
        Ok(())
    }

    #[test]
    fn recorded_removals_match_arguments_and_aliases() {
        let mut binding = KeyBinding::new("a", ["enter"]);
        let removal = KeyRemoval::from(binding.clone());
        binding.keys = vec!["return".into()];
        binding.args = json!({});
        assert!(removal.matches(&binding));
        binding.args = json!({"n":1});
        assert!(!removal.matches(&binding));
    }
}
