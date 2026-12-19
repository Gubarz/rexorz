//! The user-recorded client.keymap override layer, independent of Rex's Lua configuration.
mod lua;
pub(crate) use lua::copy_as_lua;

use crate::{
    config::preferences::KeybindPreset,
    workspace::workspace_keys::{self, Chord},
};
use anyhow::{Result, ensure};
use gpui::{App, EntityId, KeyDownEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, OnceLock},
};

#[derive(Default)]
pub(crate) struct Changed(pub Value, Vec<CopyOverride>);
impl gpui::Global for Changed {}

#[derive(Default)]
pub(crate) struct KeymapSnapshot(Vec<(EntityId, Arc<Value>)>);
impl gpui::Global for KeymapSnapshot {}

impl KeymapSnapshot {
    pub(crate) fn publish(owner: EntityId, value: Arc<Value>, cx: &mut App) {
        let snapshots = &mut cx.default_global::<Self>().0;
        snapshots.retain(|(id, _)| *id != owner);
        snapshots.push((owner, value));
    }

    pub(crate) fn remove(owner: EntityId, cx: &mut App) {
        if cx
            .try_global::<Self>()
            .is_some_and(|live| live.0.iter().any(|(id, _)| *id == owner))
        {
            cx.global_mut::<Self>().0.retain(|(id, _)| *id != owner);
        }
    }

    pub(crate) fn current(owner: EntityId, preset: KeybindPreset, cx: &App) -> Arc<Value> {
        cx.try_global::<Self>()
            .and_then(|snapshots| {
                snapshots
                    .0
                    .iter()
                    .find(|(id, _)| *id == owner)
                    .or_else(|| snapshots.0.last())
                    .map(|(_, value)| value.clone())
            })
            .unwrap_or_else(|| Arc::new(offline_keymap(preset, &overrides(cx))))
    }
}

pub(crate) fn overrides(cx: &App) -> Value {
    cx.try_global::<Changed>()
        .map(|changed| changed.0.clone())
        .unwrap_or(Value::Null)
}

fn offline_keymap(preset: KeybindPreset, overrides: &Value) -> Value {
    let mut request = workspace_keys::keymap_request(preset);
    request["overrides"] = overrides.clone();
    resolve_local_keymap(&request)
}

pub(crate) fn resolve_local_keymap(request: &Value) -> Value {
    let mut bindings: Vec<Value> = Vec::new();
    let mut modes = Vec::new();
    for layer in items(&request["defaults"]).chain(items(&request["overrides"])) {
        modes.extend(items(&layer["modes"]).cloned());
        for removal in items(&layer["removals"]) {
            bindings.retain(|binding| {
                !same_slot(binding, removal)
                    || !matches_action(binding, &removal["action"], &removal["args"])
            });
        }
        for binding in items(&layer["bindings"]) {
            let mut binding = binding.clone();
            binding["source"] = layer["name"].clone();
            bindings.push(binding);
        }
    }
    bindings.reverse();
    json!({"actions":request["actions"], "bindings":bindings, "modes":modes})
}

pub(crate) fn items(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

pub(crate) fn action_declarations(keymap: &Value) -> BTreeMap<&str, &Value> {
    static BUILTIN: OnceLock<Value> = OnceLock::new();
    let builtin = BUILTIN.get_or_init(workspace_keys::default_keymap_request);
    let mut declarations = BTreeMap::new();
    for action in items(&builtin["actions"]).chain(items(&keymap["actions"])) {
        if let Some(id) = action["name"].as_str() {
            declarations.entry(id).or_insert(action);
        }
    }
    declarations
}

pub(crate) fn chord_strings(value: &Value) -> Vec<String> {
    items(&value["keys"])
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

pub(crate) fn same_chord(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| equivalent_chord(a, b))
}

fn equivalent_chord(a: &str, b: &str) -> bool {
    fn key(key: &str) -> &str {
        match key {
            "return" => "enter",
            "escape" => "esc",
            "arrow_up" => "up",
            "arrow_down" => "down",
            "arrow_left" => "left",
            "arrow_right" => "right",
            "page_up" => "pageup",
            "page_down" => "pagedown",
            key => key
                .strip_prefix('[')
                .and_then(|key| key.strip_suffix(']'))
                .and_then(|key| {
                    key.strip_prefix("key")
                        .or_else(|| key.strip_prefix("digit"))
                })
                .filter(|key| key.len() == 1)
                .unwrap_or(key),
        }
    }
    let a = Chord::parse(a);
    let b = Chord::parse(b);
    a.modifiers == b.modifiers && key(&a.key) == key(&b.key)
}

fn same_slot(a: &Value, b: &Value) -> bool {
    a["mode"] == b["mode"] && same_chord(&chord_strings(a), &chord_strings(b))
}

pub(crate) fn args(value: &Value) -> &Value {
    if value.as_object().is_some_and(serde_json::Map::is_empty) {
        &Value::Null
    } else {
        value
    }
}

pub(crate) fn matches_action(binding: &Value, action: &Value, arguments: &Value) -> bool {
    binding["action"] == *action && args(&binding["args"]) == args(arguments)
}

pub(crate) fn conflicts<'a>(
    keymap: &'a Value,
    keys: &'a [String],
    action: &'a Value,
    arguments: &'a Value,
) -> impl Iterator<Item = &'a Value> {
    items(&keymap["bindings"]).filter(move |binding| {
        let bound = chord_strings(binding);
        !keys.is_empty()
            && !bound.is_empty()
            && binding["mode"].is_null()
            && (!matches_action(binding, action, arguments) || keys.len() != bound.len())
            && keys.iter().zip(&bound).all(|(a, b)| equivalent_chord(a, b))
    })
}

pub(crate) enum RecordOutcome {
    Changed,
    Cancel,
    Save,
    Invalid,
    Ignored,
}

pub(crate) fn record_keystroke(
    event: &KeyDownEvent,
    keys: &mut Vec<String>,
    shift: bool,
    us: bool,
) -> RecordOutcome {
    record_in_scope(event, keys, shift, us, false)
}

pub(crate) fn record_in_scope(
    event: &KeyDownEvent,
    keys: &mut Vec<String>,
    shift: bool,
    us: bool,
    copy_mode: bool,
) -> RecordOutcome {
    use RecordOutcome::*;
    let mut key = event.keystroke.key.to_lowercase();
    let mut mods = event.keystroke.modifiers;
    mods.shift |= shift;
    if us && key.len() == 1 {
        key = crate::terminal::terminal_pane::input::us_base(char::from(key.as_bytes()[0]))
            .to_string();
    }
    if matches!(key.as_str(), "escape" | "esc") {
        return Cancel;
    }
    if !copy_mode && mods == Default::default() {
        match key.as_str() {
            "enter" | "return" => return Save,
            "backspace" => {
                keys.pop();
                return Changed;
            }
            _ => {}
        }
    }
    if event.is_held || matches!(key.as_str(), "control" | "alt" | "shift" | "super" | "meta") {
        return Ignored;
    }
    if key.is_empty()
        || !copy_mode
            && keys.is_empty()
            && key.chars().count() == 1
            && !(mods.platform || mods.control || mods.alt)
    {
        return Invalid;
    }
    let code = crate::terminal::terminal_pane::input::event_key_code(&event.keystroke, us);
    if crate::terminal::terminal_pane::input::nonprinting_key(&code)
        && !equivalent_chord(&key, &code)
    {
        key = code;
    }
    let mut recorded = String::new();
    for (active, prefix) in [
        (mods.control, "ctrl+"),
        (mods.alt, "alt+"),
        (mods.shift, "shift+"),
        (mods.platform, "cmd+"),
    ] {
        if active {
            recorded.push_str(prefix);
        }
    }
    recorded.push_str(&key);
    keys.push(recorded);
    Changed
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Layer {
    bindings: Vec<Value>,
    removals: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    copy_mode: Vec<CopyOverride>,
}

fn wire(layer: &Layer) -> Value {
    let bindings: Vec<_> = layer
        .bindings
        .iter()
        .cloned()
        .chain(
            layer
                .copy_mode
                .iter()
                .filter(|edit| !edit.keys.is_empty())
                .map(|edit| edit.original.wire(&edit.keys)),
        )
        .collect();
    let removals: Vec<_> = layer
        .removals
        .iter()
        .cloned()
        .chain(
            layer
                .copy_mode
                .iter()
                .map(|edit| edit.original.wire(&edit.original.keys)),
        )
        .collect();
    json!([{"name":"recorded-shortcuts","bindings":bindings,"removals":removals}])
}

pub(crate) fn load() -> Result<Value> {
    Ok(load_changed()?.0)
}

pub(crate) fn load_changed() -> Result<Changed> {
    let path = crate::config::config_file::path("shortcuts.json")?;
    Ok(crate::config::config_file::read::<Layer>(&path)?.into())
}

impl From<Layer> for Changed {
    fn from(layer: Layer) -> Self {
        Self(wire(&layer), layer.copy_mode)
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct CopyBinding {
    pub(crate) action: String,
    pub(crate) args: Value,
    pub(crate) keys: Vec<String>,
}

impl CopyBinding {
    fn from_wire(binding: &Value) -> Option<Self> {
        let keys = chord_strings(binding);
        (binding["mode"] == workspace_keys::COPY_MODE && !keys.is_empty()).then_some(())?;
        Some(Self {
            action: binding["action"].as_str()?.into(),
            args: args(&binding["args"]).clone(),
            keys,
        })
    }

    fn wire(&self, keys: &[String]) -> Value {
        let mut binding =
            json!({"mode":workspace_keys::COPY_MODE,"action":self.action,"keys":keys});
        if !self.args.is_null() {
            binding["args"] = self.args.clone();
        }
        binding
    }

    fn same_action(&self, other: &Self) -> bool {
        self.action == other.action && args(&self.args) == args(&other.args)
    }

    fn same_binding(&self, other: &Self) -> bool {
        self.same_action(other) && same_chord(&self.keys, &other.keys)
    }
}

#[derive(Clone, Deserialize, Serialize)]
struct CopyOverride {
    original: CopyBinding,
    keys: Vec<String>,
}

pub(crate) struct CopyBindingRow {
    pub(crate) original: CopyBinding,
    pub(crate) keys: Vec<String>,
    pub(crate) modified: bool,
}

impl CopyBindingRow {
    fn conflicts_with(&self, original: &CopyBinding, keys: &[String]) -> bool {
        !self.original.same_binding(original)
            && (self.modified || !same_chord(keys, &original.keys))
            && overlapping_keys(keys, &self.keys)
    }
}

fn active_copy_rows(keymap: &Value, edits: &[CopyOverride]) -> Vec<CopyBindingRow> {
    let mut rows: Vec<_> = edits
        .iter()
        .map(|edit| CopyBindingRow {
            original: edit.original.clone(),
            keys: edit.keys.clone(),
            modified: true,
        })
        .collect();
    let defaults = items(&keymap["bindings"])
        .filter(|binding| binding["source"] != "recorded-shortcuts")
        .filter_map(CopyBinding::from_wire);
    for binding in defaults {
        if rows.iter().any(|row| row.original.same_binding(&binding)) {
            continue;
        }
        rows.push(CopyBindingRow {
            keys: binding.keys.clone(),
            original: binding,
            modified: false,
        });
    }
    rows
}

pub(crate) fn copy_rows(keymap: &Value, cx: &App) -> Vec<CopyBindingRow> {
    active_copy_rows(
        keymap,
        cx.try_global::<Changed>().map_or(&[], |changed| &changed.1),
    )
}

fn overlapping_keys(a: &[String], b: &[String]) -> bool {
    !a.is_empty() && !b.is_empty() && a.iter().zip(b).all(|(a, b)| equivalent_chord(a, b))
}

pub(crate) fn copy_conflicts(
    original: &CopyBinding,
    keys: &[String],
    keymap: &Value,
    cx: &App,
) -> Vec<CopyBinding> {
    copy_rows(keymap, cx)
        .into_iter()
        .filter(|row| row.conflicts_with(original, keys))
        .map(|row| row.original)
        .collect()
}

pub(crate) enum Edit {
    Bind(Vec<String>),
    Rebind {
        keys: Vec<String>,
        previous: Option<Vec<String>>,
        displaced: Vec<Value>,
    },
    Remove(Vec<String>),
    CopyMode {
        original: CopyBinding,
        keys: Option<Vec<String>>,
        displaced: Vec<CopyBinding>,
    },
    Reset,
    ResetAll,
}

pub(crate) enum BindingChange {
    Assign {
        keys: Vec<String>,
        previous: Option<Vec<String>>,
    },
    Remove(Vec<String>),
    Reset,
}

fn validate_keys(keys: &[String]) -> Result<()> {
    ensure!(!keys.is_empty(), "Record at least one key.");
    for key in keys {
        ensure!(
            !key.trim().is_empty() && !key.contains('\0') && !Chord::parse(key).key.is_empty(),
            "Provide nonempty key chords"
        );
    }
    Ok(())
}

pub(crate) fn prepare_edit(
    action: &str,
    arguments: &Value,
    original: Option<CopyBinding>,
    change: BindingChange,
    keymap: &Value,
    cx: &App,
) -> Result<Edit> {
    ensure!(
        arguments.is_null() || arguments.is_object(),
        "args must be an object"
    );
    if let BindingChange::Assign { keys, previous } = &change {
        ensure!(
            action_declarations(keymap).contains_key(action),
            "No available action named {action}"
        );
        validate_keys(keys)?;
        if let Some(previous) = previous {
            validate_keys(previous)?;
        }
    }
    if let Some(original) = original {
        let keys = match change {
            BindingChange::Assign { keys, .. } => Some(keys),
            BindingChange::Remove(_) => Some(Vec::new()),
            BindingChange::Reset => None,
        };
        let displaced = copy_conflicts(
            &original,
            keys.as_deref().unwrap_or(&original.keys),
            keymap,
            cx,
        );
        return Ok(Edit::CopyMode {
            original,
            keys,
            displaced,
        });
    }
    Ok(match change {
        BindingChange::Assign { keys, previous } => Edit::Rebind {
            displaced: conflicts(keymap, &keys, &json!(action), arguments)
                .cloned()
                .collect(),
            keys,
            previous,
        },
        BindingChange::Remove(keys) => {
            validate_keys(&keys)?;
            Edit::Remove(keys)
        }
        BindingChange::Reset => Edit::Reset,
    })
}

struct SaveJob {
    action: String,
    args: Value,
    edit: Edit,
    reply: tokio::sync::oneshot::Sender<(usize, Result<Changed>)>,
}

struct Saves {
    queue: async_channel::Sender<SaveJob>,
    published: usize,
}

impl gpui::Global for Saves {}

pub(crate) fn save_background(
    action: String,
    args: Value,
    edit: Edit,
    cx: &mut App,
) -> gpui::Task<Result<()>> {
    if cx.try_global::<Saves>().is_none() {
        let (queue, jobs) = async_channel::unbounded::<SaveJob>();
        cx.background_executor()
            .spawn(async move {
                let mut sequence = 0;
                while let Ok(SaveJob {
                    action,
                    args,
                    edit,
                    reply,
                }) = jobs.recv().await
                {
                    sequence += 1;
                    let _ = reply.send((sequence, save(&action, &args, edit)));
                }
            })
            .detach();
        cx.set_global(Saves {
            queue,
            published: 0,
        });
    }
    let (reply, done) = tokio::sync::oneshot::channel();
    let _ = cx.global::<Saves>().queue.try_send(SaveJob {
        action,
        args,
        edit,
        reply,
    });
    cx.spawn(async move |cx| {
        let (sequence, value) = done.await?;
        let changed = value?;
        cx.update(|cx| {
            let saves = cx.global_mut::<Saves>();
            if sequence > saves.published {
                saves.published = sequence;
                cx.set_global(changed);
            }
        })?;
        Ok(())
    })
}

fn save(action: &str, args: &Value, edit: Edit) -> Result<Changed> {
    save_at(
        &crate::config::config_file::path("shortcuts.json")?,
        action,
        args,
        edit,
    )
    .map(Changed::from)
}

fn save_at(path: &Path, action: &str, args: &Value, edit: Edit) -> Result<Layer> {
    let args = self::args(args);
    let (layer, ()) = crate::config::config_file::edit(path, |layer: &mut Layer| {
        let mut binding = json!({"action":action});
        if !args.is_null() {
            binding["args"] = args.clone();
        }
        match edit {
            Edit::Bind(keys) => layer.bind(binding, &keys)?,
            Edit::Rebind {
                keys,
                previous,
                displaced,
            } => {
                if let Some(previous) = previous.filter(|previous| !same_chord(previous, &keys)) {
                    let mut removal = binding.clone();
                    removal["keys"] = json!(previous);
                    layer.remove(removal);
                }
                for mut conflict in displaced {
                    let recorded = conflict["source"] == "recorded-shortcuts";
                    if let Some(fields) = conflict.as_object_mut() {
                        fields.retain(|key, value| {
                            matches!(key.as_str(), "action" | "keys")
                                || key == "args" && !self::args(value).is_null()
                        });
                    }
                    if recorded {
                        layer.bindings.retain(|v| !same_slot(v, &conflict));
                    } else {
                        layer.remove(conflict);
                    }
                }
                layer.bind(binding, &keys)?;
            }
            Edit::Remove(keys) => {
                binding["keys"] = json!(keys);
                layer.remove(binding);
            }
            Edit::CopyMode {
                original,
                keys,
                displaced,
            } => {
                layer.edit_copy_mode(original, keys, displaced);
            }
            Edit::Reset => {
                let matches = |v: &Value| matches_action(v, &binding["action"], args);
                layer.bindings.retain(|v| !matches(v));
                layer.removals.retain(|v| !matches(v));
            }
            Edit::ResetAll => *layer = Layer::default(),
        }
        Ok(crate::config::config_file::Edit::Write(()))
    })?;
    Ok(layer)
}

impl Layer {
    fn edit_copy_mode(
        &mut self,
        original: CopyBinding,
        keys: Option<Vec<String>>,
        displaced: Vec<CopyBinding>,
    ) {
        let target = keys.as_deref().unwrap_or(&original.keys);
        self.copy_mode
            .retain(|edit| !edit.original.same_binding(&original));
        for edit in &mut self.copy_mode {
            if overlapping_keys(&edit.keys, target) {
                edit.keys.clear();
            }
        }
        for source in displaced {
            self.copy_mode
                .retain(|edit| !edit.original.same_binding(&source));
            self.copy_mode.push(CopyOverride {
                original: source,
                keys: Vec::new(),
            });
        }
        if let Some(keys) = keys.filter(|keys| !same_chord(keys, &original.keys)) {
            self.copy_mode.push(CopyOverride { original, keys });
        }
    }

    fn bind(&mut self, mut binding: Value, keys: &[String]) -> Result<()> {
        ensure!(!keys.is_empty(), "record at least one key");
        binding["keys"] = json!(keys);
        self.bindings.retain(|v| !same_slot(v, &binding));
        self.removals.retain(|v| {
            !same_slot(v, &binding) || !matches_action(v, &binding["action"], &binding["args"])
        });
        self.bindings.push(binding);
        Ok(())
    }

    fn remove(&mut self, binding: Value) {
        let before = self.bindings.len();
        let matches = |v: &Value| {
            same_slot(v, &binding) && matches_action(v, &binding["action"], &binding["args"])
        };
        self.bindings.retain(|v| !matches(v));
        if before == self.bindings.len() && !self.removals.iter().any(matches) {
            self.removals.push(binding);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Keystroke, Modifiers};

    #[test]
    fn declarations_keep_client_actions_when_the_server_omits_them() {
        let keymap = json!({"actions":[
            {"name":"server.custom","title":"Server Custom"},
            {"name":"client.settings","title":"Server Replacement"}
        ]});
        let declarations = action_declarations(&keymap);
        assert_eq!(declarations["client.settings"]["title"], "Settings…");
        assert_eq!(declarations["server.custom"]["title"], "Server Custom");
    }

    fn save_at(path: &Path, action: &str, args: &Value, edit: Edit) -> Result<Value> {
        super::save_at(path, action, args, edit).map(|layer| wire(&layer))
    }

    #[test]
    fn prefixes_displace_logically_equivalent_bindings_and_unbinds_drop_recordings() -> Result<()> {
        let keymap = json!({"bindings": [
            {"keys":["super+[Digit1]", "return"], "action":"pane.zoom"},
            {"keys":["cmd+[KeyX]", "escape"], "action":"pane.close"}
        ]});
        let action = json!("session.new");
        let short = vec!["cmd+1".to_owned()];
        assert_eq!(conflicts(&keymap, &short, &action, &Value::Null).count(), 1);
        assert!(same_chord(
            &["super+[KeyX]".into(), "escape".into()],
            &["cmd+x".into(), "esc".into()]
        ));
        assert!(same_chord(&["return".into()], &["enter".into()]));
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("shortcuts.json");
        save_at(&path, "session.new", &json!({}), Edit::Bind(short.clone()))?;
        let layer = save_at(&path, "session.new", &Value::Null, Edit::Remove(short))?;
        assert_eq!(layer[0]["bindings"], json!([]));
        assert_eq!(layer[0]["removals"], json!([]));
        Ok(())
    }

    #[test]
    fn removals_keep_parameterized_args_and_reset_all_clears_the_layer() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let path = fixture.path().join("shortcuts.json");
        let args = json!({"index":1});
        let keys = vec!["cmd+[Digit1]".into()];
        let saved = save_at(&path, "client.tab.goto", &args, Edit::Remove(keys.clone()))?;
        assert_eq!(saved[0]["removals"][0]["args"], args);
        let default = offline_keymap(KeybindPreset::Default, &saved);
        assert!(
            !items(&default["bindings"])
                .any(|item| item["action"] == "client.tab.goto" && item["args"] == args)
        );
        assert!(
            items(&default["bindings"])
                .any(|item| item["action"] == "client.tab.goto"
                    && item["args"] == json!({"index":2}))
        );
        save_at(&path, "client.tab.goto", &args, Edit::Bind(keys))?;
        let reset = save_at(&path, "", &Value::Null, Edit::ResetAll)?;
        assert_eq!(reset[0]["bindings"], json!([]));
        assert_eq!(reset[0]["removals"], json!([]));
        Ok(())
    }

    #[test]
    fn a_normalized_chord_displaces_its_global_owner() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let path = fixture.path().join("shortcuts.json");
        let keymap = json!({"bindings": [
            {"keys":["super+t"], "action":"client.tab.new", "source":"default"},
            {"keys":["cmd+t"], "action":"pane.zoom", "source":"recorded-shortcuts"},
            {"keys":["cmd+t"], "action":"mode.action", "mode":"test"}
        ]});
        let action = json!("session.new");
        let keys = vec!["cmd+t".to_owned()];
        let displaced: Vec<Value> = conflicts(&keymap, &keys, &action, &Value::Null)
            .cloned()
            .collect();
        assert_eq!(displaced.len(), 2);
        save_at(&path, "pane.zoom", &Value::Null, Edit::Bind(keys.clone()))?;
        let saved = save_at(
            &path,
            "session.new",
            &Value::Null,
            Edit::Rebind {
                keys,
                previous: Some(vec!["shift+cmd+n".into()]),
                displaced,
            },
        )?;
        assert_eq!(
            saved[0]["bindings"],
            json!([{"keys":["cmd+t"], "action":"session.new"}])
        );
        let removals = &saved[0]["removals"];
        assert!(items(removals).any(|item| item["keys"] == json!(["super+t"])));
        assert!(items(removals).any(|item| item["keys"] == json!(["shift+cmd+n"])));
        Ok(())
    }

    #[test]
    fn copy_mode_edits_preserve_action_arguments_and_track_each_alias() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("shortcuts.json");
        let mode = json!(workspace_keys::COPY_MODE);
        let left = json!({"motion":"left"});
        let action = "pane.copy_mode.move";
        let binding = |keys: &str| CopyBinding {
            action: action.into(),
            args: left.clone(),
            keys: vec![keys.into()],
        };
        let edit = |original, keys, displaced| {
            save_at(
                &path,
                "",
                &Value::Null,
                Edit::CopyMode {
                    original,
                    keys,
                    displaced,
                },
            )
        };
        save_at(
            &path,
            "pane.zoom",
            &Value::Null,
            Edit::Bind(vec!["h".into()]),
        )?;
        let changed = edit(binding("h"), Some(vec!["a".into()]), vec![])?;
        let expected = json!({"action":action,"args":left,"keys":["a"],"mode":mode});
        assert!(items(&changed[0]["bindings"]).any(|row| *row == expected));
        assert_eq!(
            changed[0]["removals"],
            json!([{"action":action,"args":left,"keys":["h"],"mode":mode}])
        );
        let changed = edit(binding("left"), Some(vec![]), vec![])?;
        let live = offline_keymap(KeybindPreset::Default, &changed);
        let left_chords = |keymap: &Value| {
            items(&keymap["bindings"])
                .filter(|row| row["mode"] == mode && row["args"] == left)
                .map(chord_strings)
                .collect::<Vec<_>>()
        };
        assert_eq!(left_chords(&live), vec![vec![String::from("a")]]);
        let reset = edit(binding("h"), None, vec![])?;
        let live = offline_keymap(KeybindPreset::Default, &reset);
        assert_eq!(left_chords(&live), vec![vec![String::from("h")]]);
        assert!(items(&live["bindings"]).any(|row| {
            row["action"] == "pane.zoom" && row["mode"].is_null() && row["keys"] == json!(["h"])
        }));
        let changed = crate::config::config_file::read::<Layer>(&path)?;
        let rows = active_copy_rows(&live, &changed.copy_mode);
        assert!(rows.iter().any(|row| {
            row.original.same_binding(&binding("left")) && row.modified && row.keys.is_empty()
        }));
        Ok(())
    }

    #[test]
    fn copy_mode_conflicts_unbind_the_displaced_shortcut_and_reset_restores_its_original() {
        let mut layer = Layer::default();
        let binding = |key: &str, motion: &str| CopyBinding {
            action: "pane.copy_mode.move".into(),
            args: json!({"motion":motion}),
            keys: vec![key.into()],
        };
        let left = binding("h", "left");
        let right = binding("l", "right");
        layer.edit_copy_mode(left.clone(), Some(vec!["a".into()]), vec![]);
        layer.edit_copy_mode(right.clone(), Some(vec!["a".into()]), vec![left.clone()]);
        let overrides = wire(&layer);
        assert_eq!(overrides[0]["bindings"], json!([right.wire(&["a".into()])]));
        assert_eq!(overrides[0]["removals"].as_array().map(Vec::len), Some(2));
        layer.edit_copy_mode(left, None, vec![]);
        let overrides = wire(&layer);
        assert_eq!(overrides[0]["removals"], json!([right.wire(&right.keys)]));
    }

    #[test]
    fn restoring_zero_keeps_the_shared_copy_mode_default() {
        let keymap = offline_keymap(KeybindPreset::Default, &Value::Null);
        let rows = active_copy_rows(&keymap, &[]);
        let keys = vec![String::from("0")];
        let zero_rows: Vec<_> = rows
            .iter()
            .filter(|row| same_chord(&row.keys, &keys))
            .collect();
        assert_eq!(zero_rows.len(), 2);
        assert_ne!(zero_rows[0].original.action, zero_rows[1].original.action);
        assert!(!zero_rows[0].conflicts_with(&zero_rows[1].original, &keys));
        let custom = CopyBindingRow {
            original: zero_rows[0].original.clone(),
            keys: keys.clone(),
            modified: true,
        };
        assert!(custom.conflicts_with(&zero_rows[1].original, &keys));
    }

    #[test]
    fn mode_recording_accepts_plain_typing_keys() {
        let mut keys = Vec::new();
        let event = |key: &str| KeyDownEvent {
            keystroke: Keystroke {
                xkb_key_name: None,
                is_keypad: false,
                modifiers: Default::default(),
                key: key.into(),
                key_char: None,
            },
            is_held: false,
        };
        assert!(matches!(
            record_in_scope(&event("h"), &mut keys, false, true, true),
            RecordOutcome::Changed
        ));
        assert!(matches!(
            record_in_scope(&event("enter"), &mut keys, false, true, true),
            RecordOutcome::Changed
        ));
        assert!(matches!(
            record_in_scope(&event("backspace"), &mut keys, false, true, true),
            RecordOutcome::Changed
        ));
        assert_eq!(keys, ["h", "enter", "backspace"]);
    }

    #[test]
    fn recorder_normalizes_all_modifiers_and_preserves_chord_order() {
        let mut keys = Vec::new();
        let event = |key: &str, modifiers| KeyDownEvent {
            keystroke: Keystroke {
                xkb_key_name: None,
                is_keypad: false,
                modifiers,
                key: key.into(),
                key_char: None,
            },
            is_held: false,
        };
        assert!(matches!(
            record_keystroke(&event("q", Modifiers::default()), &mut keys, false, true),
            RecordOutcome::Invalid
        ));
        let modifiers = Modifiers {
            control: true,
            alt: true,
            shift: true,
            platform: true,
            ..Default::default()
        };
        record_keystroke(&event("Q", modifiers), &mut keys, false, true);
        record_keystroke(&event("f", Modifiers::default()), &mut keys, false, true);
        assert_eq!(keys, ["ctrl+alt+shift+cmd+q", "f"]);
        let mut shifted = Vec::new();
        record_keystroke(
            &event(
                "}",
                Modifiers {
                    platform: true,
                    ..Default::default()
                },
            ),
            &mut shifted,
            true,
            true,
        );
        assert_eq!(shifted, ["shift+cmd+]"]);
        record_keystroke(
            &event("backspace", Modifiers::default()),
            &mut keys,
            false,
            true,
        );
        assert_eq!(keys, ["ctrl+alt+shift+cmd+q"]);
        assert!(matches!(
            record_keystroke(
                &event("enter", Modifiers::default()),
                &mut keys,
                false,
                true
            ),
            RecordOutcome::Save
        ));
        assert!(matches!(
            record_keystroke(
                &event("escape", Modifiers::default()),
                &mut keys,
                false,
                true
            ),
            RecordOutcome::Cancel
        ));
    }
}
