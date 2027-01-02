//! The user-recorded client.keymap override layer, independent of Rex's Lua configuration.
mod lua;
pub(crate) use lua::copy_as_lua;

use crate::{
    config::preferences::KeybindPreset,
    workspace::workspace_keys::{self, Chord},
};
use anyhow::{Result, ensure};
use gpui::{App, EntityId, KeyDownEvent};
use rex_api::workspace::{
    chord::{equivalent_chord, same_chord},
    keymap::{
        ActionDecl, ClientKeymap, KeyBinding, KeyRemoval, KeymapLayer, shortcut_args as args,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path, sync::Arc};

#[derive(Default)]
pub(crate) struct Changed(pub Vec<KeymapLayer>, Vec<CopyOverride>);
impl gpui::Global for Changed {}

#[derive(Default)]
pub(crate) struct KeymapSnapshot(Vec<(EntityId, Arc<ClientKeymap>)>);
impl gpui::Global for KeymapSnapshot {}

impl KeymapSnapshot {
    pub(crate) fn publish(owner: EntityId, value: Arc<ClientKeymap>, cx: &mut App) {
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

    pub(crate) fn current(owner: EntityId, preset: KeybindPreset, cx: &App) -> Arc<ClientKeymap> {
        cx.try_global::<Self>()
            .and_then(|snapshots| {
                snapshots
                    .0
                    .iter()
                    .find(|(id, _)| *id == owner)
                    .or_else(|| snapshots.0.last())
                    .map(|(_, value)| value.clone())
            })
            .unwrap_or_else(|| Arc::new(offline_keymap(preset, overrides(cx))))
    }
}

pub(crate) fn overrides(cx: &App) -> Vec<KeymapLayer> {
    cx.try_global::<Changed>()
        .map(|changed| changed.0.clone())
        .unwrap_or_default()
}

fn offline_keymap(preset: KeybindPreset, overrides: Vec<KeymapLayer>) -> ClientKeymap {
    let mut request = workspace_keys::keymap_request(preset);
    request.overrides = overrides;
    request.resolve_local()
}

pub(crate) fn action_declarations(keymap: &ClientKeymap) -> BTreeMap<&str, &ActionDecl> {
    let mut declarations = BTreeMap::new();
    for action in workspace_keys::builtin_actions()
        .iter()
        .chain(&keymap.actions)
    {
        declarations.entry(action.name.as_str()).or_insert(action);
    }
    declarations
}

fn same_slot(a: &KeyBinding, b: &KeyBinding) -> bool {
    a.mode == b.mode && same_chord(&a.keys, &b.keys)
}

fn same_binding(a: &KeyBinding, b: &KeyBinding) -> bool {
    a.action == b.action && args(&a.args) == args(&b.args) && same_slot(a, b)
}

fn exact_removal(removal: &KeyRemoval, binding: &KeyBinding) -> bool {
    !removal.is_wildcard() && removal.matches(binding)
}

pub(crate) fn conflicts<'a>(
    keymap: &'a ClientKeymap,
    keys: &'a [String],
    action: &'a str,
    arguments: &'a Value,
) -> impl Iterator<Item = &'a KeyBinding> {
    keymap.bindings.iter().filter(move |binding| {
        binding.mode.is_none()
            && (binding.action != action
                || args(&binding.args) != args(arguments)
                || keys.len() != binding.keys.len())
            && overlapping_keys(keys, &binding.keys)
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
    bindings: Vec<KeyBinding>,
    removals: Vec<KeyRemoval>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    copy_mode: Vec<CopyOverride>,
}

fn wire(layer: &Layer) -> Vec<KeymapLayer> {
    let mut recorded = KeymapLayer {
        name: "recorded-shortcuts".into(),
        bindings: layer.bindings.clone(),
        removals: layer.removals.clone(),
        ..Default::default()
    };
    for edit in &layer.copy_mode {
        recorded
            .removals
            .push(edit.original.wire(&edit.original.keys).into());
        if !edit.keys.is_empty() {
            recorded.bindings.push(edit.original.wire(&edit.keys));
        }
    }
    vec![recorded]
}

pub(crate) fn load() -> Result<Vec<KeymapLayer>> {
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
    fn from_wire(binding: &KeyBinding) -> Option<Self> {
        (binding.mode.as_deref() == Some(workspace_keys::COPY_MODE) && !binding.keys.is_empty())
            .then_some(())?;
        Some(Self {
            action: binding.action.clone(),
            args: args(&binding.args).clone(),
            keys: binding.keys.clone(),
        })
    }

    fn wire(&self, keys: &[String]) -> KeyBinding {
        let mut binding = KeyBinding::new(&self.action, keys);
        binding.mode = Some(workspace_keys::COPY_MODE.into());
        binding.args = self.args.clone();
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

fn active_copy_rows(keymap: &ClientKeymap, edits: &[CopyOverride]) -> Vec<CopyBindingRow> {
    let mut rows: Vec<_> = edits
        .iter()
        .map(|edit| CopyBindingRow {
            original: edit.original.clone(),
            keys: edit.keys.clone(),
            modified: true,
        })
        .collect();
    let defaults = keymap
        .bindings
        .iter()
        .filter(|binding| binding.source.as_deref() != Some("recorded-shortcuts"))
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

pub(crate) fn copy_rows(keymap: &ClientKeymap, cx: &App) -> Vec<CopyBindingRow> {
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
    keymap: &ClientKeymap,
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
        displaced: Vec<KeyBinding>,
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
    keymap: &ClientKeymap,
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
            displaced: conflicts(keymap, &keys, action, arguments)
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

fn save_at(path: &Path, action: &str, arguments: &Value, edit: Edit) -> Result<Layer> {
    let arguments = args(arguments);
    let binding = |keys: Vec<String>| {
        let mut binding = KeyBinding::new(action, keys);
        binding.args = arguments.clone();
        binding
    };
    let (layer, ()) = crate::config::config_file::edit(path, |layer: &mut Layer| {
        match edit {
            Edit::Bind(keys) => layer.bind(binding(keys))?,
            Edit::Rebind {
                keys,
                previous,
                displaced,
            } => {
                if let Some(previous) = previous.filter(|previous| !same_chord(previous, &keys)) {
                    layer.remove(binding(previous));
                }
                for conflict in displaced {
                    if conflict.source.as_deref() == Some("recorded-shortcuts") {
                        layer.bindings.retain(|v| !same_slot(v, &conflict));
                    } else {
                        let mut removal = KeyBinding::new(conflict.action, conflict.keys);
                        removal.args = args(&conflict.args).clone();
                        layer.remove(removal);
                    }
                }
                layer.bind(binding(keys))?;
            }
            Edit::Remove(keys) => layer.remove(binding(keys)),
            Edit::CopyMode {
                original,
                keys,
                displaced,
            } => {
                layer.edit_copy_mode(original, keys, displaced);
            }
            Edit::Reset => {
                layer
                    .bindings
                    .retain(|v| v.action != action || args(&v.args) != arguments);
                layer
                    .removals
                    .retain(|v| v.action.as_deref() != Some(action) || args(&v.args) != arguments);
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

    fn bind(&mut self, binding: KeyBinding) -> Result<()> {
        ensure!(!binding.keys.is_empty(), "record at least one key");
        self.bindings.retain(|v| !same_slot(v, &binding));
        self.removals.retain(|v| !exact_removal(v, &binding));
        self.bindings.push(binding);
        Ok(())
    }

    fn remove(&mut self, binding: KeyBinding) {
        let before = self.bindings.len();
        self.bindings.retain(|v| !same_binding(v, &binding));
        if before == self.bindings.len()
            && !self.removals.iter().any(|v| exact_removal(v, &binding))
        {
            self.removals.push(binding.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Keystroke, Modifiers};
    use rex_api::workspace::keymap::KeymapRequest;
    use serde_json::json;

    #[test]
    fn declarations_keep_client_actions_when_the_server_omits_them() -> Result<()> {
        let keymap = serde_json::from_value(json!({"actions":[
            {"name":"server.custom","title":"Server Custom"},
            {"name":"client.settings","title":"Server Replacement"}
        ]}))?;
        let declarations = action_declarations(&keymap);
        assert_eq!(
            declarations["client.settings"].title.as_deref(),
            Some("Settings…")
        );
        assert_eq!(
            declarations["server.custom"].title.as_deref(),
            Some("Server Custom")
        );
        Ok(())
    }

    #[test]
    fn offline_bindings_keep_priority_and_source_after_a_targeted_removal() -> Result<()> {
        let recorded: Layer = serde_json::from_value(json!({
            "removals":[{"action":"first","keys":["ctrl+a"],"args":{}}],
            "bindings":[{"action":"third","keys":["ctrl+a"]}]
        }))?;
        let map = KeymapRequest {
            defaults: vec![KeymapLayer {
                name: "default".into(),
                bindings: vec![
                    KeyBinding::new("first", ["ctrl+a"]),
                    KeyBinding::new("second", ["ctrl+a"]),
                ],
                ..Default::default()
            }],
            overrides: wire(&recorded),
            ..Default::default()
        }
        .resolve_local();
        let order: Vec<_> = map
            .bindings
            .iter()
            .map(|b| (b.action.as_str(), b.source.as_deref()))
            .collect();
        assert_eq!(
            order,
            [
                ("third", Some("recorded-shortcuts")),
                ("second", Some("default"))
            ]
        );
        Ok(())
    }

    #[test]
    fn prefixes_displace_logically_equivalent_bindings_and_unbinds_drop_recordings() -> Result<()> {
        let keymap = serde_json::from_value(json!({"bindings": [
            {"keys":["super+[Digit1]", "return"], "action":"pane.zoom"},
            {"keys":["cmd+[KeyX]", "escape"], "action":"pane.close"}
        ]}))?;
        let short = vec!["cmd+1".to_owned()];
        assert_eq!(
            conflicts(&keymap, &short, "session.new", &Value::Null).count(),
            1
        );
        assert!(same_chord(
            &["super+[KeyX]".into(), "escape".into()],
            &["cmd+x".into(), "esc".into()]
        ));
        assert!(same_chord(&["return".into()], &["enter".into()]));
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("shortcuts.json");
        save_at(&path, "session.new", &json!({}), Edit::Bind(short.clone()))?;
        let layer = save_at(&path, "session.new", &Value::Null, Edit::Remove(short))?;
        assert!(layer.bindings.is_empty());
        assert!(layer.removals.is_empty());
        Ok(())
    }

    #[test]
    fn edits_preserve_actionless_removals() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let path = fixture.path().join("shortcuts.json");
        let keys = vec!["ctrl+a".to_owned()];
        let wildcard = json!({"keys":keys});
        let empty = json!({"keys":keys,"action":""});
        let exact = json!({"keys":keys,"action":"pane.zoom"});
        std::fs::write(
            &path,
            json!({"removals":[wildcard,empty,exact]}).to_string(),
        )?;
        let bound = save_at(&path, "pane.zoom", &Value::Null, Edit::Bind(keys.clone()))?;
        assert_eq!(
            serde_json::to_value(&bound.removals)?,
            json!([wildcard, empty])
        );
        save_at(&path, "pane.zoom", &Value::Null, Edit::Reset)?;
        let removed = save_at(&path, "pane.zoom", &Value::Null, Edit::Remove(keys))?;
        assert_eq!(
            serde_json::to_value(&removed.removals)?,
            json!([wildcard, empty, exact])
        );
        save_at(&path, "pane.zoom", &Value::Null, Edit::Reset)?;
        assert_eq!(
            crate::config::config_file::read::<Value>(&path)?,
            json!({"bindings":[],"removals":[wildcard,empty]})
        );
        Ok(())
    }

    #[test]
    fn removals_keep_parameterized_args_and_reset_all_clears_the_layer() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let path = fixture.path().join("shortcuts.json");
        let args = json!({"index":1});
        let keys = vec!["cmd+[Digit1]".into()];
        let saved = save_at(&path, "client.tab.goto", &args, Edit::Remove(keys.clone()))?;
        assert_eq!(saved.removals[0].args, args);
        let default = offline_keymap(KeybindPreset::Default, wire(&saved));
        assert!(
            !default
                .bindings
                .iter()
                .any(|item| item.action == "client.tab.goto" && item.args == args)
        );
        assert!(
            default
                .bindings
                .iter()
                .any(|item| item.action == "client.tab.goto" && item.args == json!({"index":2}))
        );
        save_at(&path, "client.tab.goto", &args, Edit::Bind(keys))?;
        let reset = save_at(&path, "", &Value::Null, Edit::ResetAll)?;
        assert!(reset.bindings.is_empty());
        assert!(reset.removals.is_empty());
        assert_eq!(
            crate::config::config_file::read::<Value>(&path)?,
            json!({"bindings":[],"removals":[]})
        );
        Ok(())
    }

    #[test]
    fn a_normalized_chord_displaces_its_global_owner() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let path = fixture.path().join("shortcuts.json");
        let keymap = serde_json::from_value(json!({"bindings": [
            {"keys":["super+t"], "action":"client.tab.goto", "source":"default", "args":{"index":1}, "extra":"metadata"},
            {"keys":["cmd+t"], "action":"pane.zoom", "source":"recorded-shortcuts"},
            {"keys":["cmd+t"], "action":"mode.action", "mode":"test"}
        ]}))?;
        let keys = vec!["cmd+t".to_owned()];
        let displaced: Vec<_> = conflicts(&keymap, &keys, "session.new", &Value::Null)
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
        assert_eq!(saved.bindings, [KeyBinding::new("session.new", ["cmd+t"])]);
        assert_eq!(
            crate::config::config_file::read::<Value>(&path)?,
            json!({
                "bindings": [{"keys":["cmd+t"], "action":"session.new"}],
                "removals": [
                    {"action":"session.new","keys":["shift+cmd+n"]},
                    {"action":"client.tab.goto","keys":["super+t"],"args":{"index":1}}
                ]
            })
        );
        Ok(())
    }

    #[test]
    fn copy_mode_edits_preserve_action_arguments_and_track_each_alias() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("shortcuts.json");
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
        assert_eq!(
            crate::config::config_file::read::<Value>(&path)?,
            json!({
                "bindings":[{"action":"pane.zoom","keys":["h"]}],
                "removals":[],
                "copy_mode":[{"original":{"action":action,"args":left,"keys":["h"]},"keys":["a"]}]
            })
        );
        let overrides = wire(&changed);
        let mut expected = KeyBinding::new(action, ["a"]);
        expected.mode = Some(workspace_keys::COPY_MODE.into());
        expected.args = left.clone();
        assert!(overrides[0].bindings.contains(&expected));
        expected.keys = vec!["h".into()];
        assert_eq!(overrides[0].removals, [KeyRemoval::from(expected)]);
        let changed = edit(binding("left"), Some(vec![]), vec![])?;
        let live = offline_keymap(KeybindPreset::Default, wire(&changed));
        let left_chords = |keymap: &ClientKeymap| {
            keymap
                .bindings
                .iter()
                .filter(|row| {
                    row.mode.as_deref() == Some(workspace_keys::COPY_MODE) && row.args == left
                })
                .map(|row| row.keys.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(left_chords(&live), vec![vec![String::from("a")]]);
        let reset = edit(binding("h"), None, vec![])?;
        let live = offline_keymap(KeybindPreset::Default, wire(&reset));
        assert_eq!(left_chords(&live), vec![vec![String::from("h")]]);
        assert!(
            live.bindings.iter().any(|row| {
                row.action == "pane.zoom" && row.mode.is_none() && row.keys == ["h"]
            })
        );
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
        assert_eq!(overrides[0].bindings, [right.wire(&["a".into()])]);
        assert_eq!(overrides[0].removals.len(), 2);
        layer.edit_copy_mode(left, None, vec![]);
        let overrides = wire(&layer);
        assert_eq!(
            overrides[0].removals,
            [KeyRemoval::from(right.wire(&right.keys))]
        );
    }

    #[test]
    fn restoring_zero_keeps_the_shared_copy_mode_default() {
        let keymap = offline_keymap(KeybindPreset::Default, vec![]);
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
