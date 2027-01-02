//! Resolve the workspace's server-merged Rex shortcuts before terminal input.

use crate::{
    action_catalog::{COPY_MODE, action_title, presets},
    platform::keyboard,
};
use gpui::{KeyDownEvent, Keystroke, Modifiers};
use rex_api::workspace::keymap::{ClientKeymap, KeyBinding, shortcut_args};
use rex_commands::{
    Builtin, Command,
    navigation::{SessionCommand, TabCommand, selected_session},
};
use rex_keys::{KeyChord, Stroke, press_id};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

enum ShortcutLabel<'a> {
    Chords(&'a [KeyChord]),
    Block(&'a str),
}

/// A single string argument can be looked up directly from a typed palette row.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ShortcutArgs<'a> {
    Text(&'a str, &'a str),
    Other(&'a Value),
}

impl<'a> From<&'a Value> for ShortcutArgs<'a> {
    fn from(value: &'a Value) -> Self {
        if let Some(map) = value.as_object()
            && map.len() == 1
            && let Some((name, Value::String(text))) = map.iter().next()
        {
            return Self::Text(name, text);
        }
        Self::Other(shortcut_args(value))
    }
}

pub(crate) struct CommandShortcuts<'a>(HashMap<(&'a str, ShortcutArgs<'a>), ShortcutLabel<'a>>);

impl CommandShortcuts<'_> {
    pub(crate) fn session_labels(&self) -> HashMap<&str, String> {
        self.0
            .keys()
            .filter_map(|&(action, args)| {
                let ShortcutArgs::Text("session_id", id) = args else {
                    return None;
                };
                if action != Builtin::SessionSelect.id() {
                    return None;
                }
                Some((id, self.label(action, args)?))
            })
            .collect()
    }

    pub(crate) fn label<'a>(
        &self,
        action: &str,
        args: impl Into<ShortcutArgs<'a>>,
    ) -> Option<String> {
        Some(match self.0.get(&(action, args.into()))? {
            ShortcutLabel::Block(key) => KeyChord::block_label(key),
            ShortcutLabel::Chords(keys) => keys
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", "),
        })
    }
}

struct ActiveMode {
    name: String,
    once: bool,
    follows_copy: bool,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Shortcut {
    Command(Command),
    Builtin(Builtin, Value),
    Perform { action: String, args: Value },
    Forward { prefix: Vec<String> },
    ForwardCopy,
    Consumed,
}

/// Borrow the keymap until an eligible command actually needs to be dispatched.
pub(crate) enum ShortcutCandidate<'a> {
    Command(Command),
    Builtin(Builtin, &'a Value),
    SelectSession(&'a str),
    Binding(&'a KeyBinding),
}

impl<'a> ShortcutCandidate<'a> {
    fn from_binding(binding: &'a KeyBinding) -> Option<(Option<Builtin>, Self)> {
        let Some(builtin) = Builtin::from_id(&binding.action) else {
            return Some((None, Self::Binding(binding)));
        };
        if builtin == Builtin::SessionSelect
            && let Some(id) = selected_session(&binding.args)
        {
            return Some((Some(builtin), Self::SelectSession(id)));
        }
        let shortcut = match Command::decode(builtin, &binding.args).ok()? {
            Some(command) => Self::Command(command),
            None => Self::Builtin(builtin, &binding.args),
        };
        Some((Some(builtin), shortcut))
    }

    fn into_shortcut(self) -> Shortcut {
        match self {
            Self::Command(command) => Shortcut::Command(command),
            Self::Builtin(builtin, args) => Shortcut::Builtin(builtin, args.clone()),
            Self::SelectSession(id) => {
                Shortcut::Command(Command::Session(SessionCommand::Select(id.to_owned())))
            }
            Self::Binding(binding) => Shortcut::Perform {
                action: binding.action.clone(),
                args: binding.args.clone(),
            },
        }
    }
}

// The merged keymap owns action metadata and original spellings. The
// desktop caches parsed chords in that order and a fast repeat lookup.
struct CompiledKeymap {
    source: Arc<ClientKeymap>,
    chords: Vec<Vec<KeyChord>>,
    repeating_actions: HashSet<String>,
}

impl CompiledKeymap {
    fn has_zellij_mode(&self, mode: &str) -> bool {
        self.bindings().any(|(b, _)| {
            b.mode.as_deref() == Some(mode) && b.source.as_deref() == Some(presets::ZELLIJ_LAYER)
        })
    }

    fn bindings(&self) -> impl Iterator<Item = (&KeyBinding, &[KeyChord])> {
        self.source
            .bindings
            .iter()
            .zip(self.chords.iter().map(Vec::as_slice))
            .filter(|(_, chords)| !chords.is_empty())
    }
}

#[derive(Default)]
pub(crate) struct WorkspaceKeymap {
    keymap: Option<CompiledKeymap>,
    active: Vec<ActiveMode>,
    prefix: Vec<Stroke>,
    hint_due: Option<std::time::Instant>,
    force_hints: bool,
    held: HashSet<String>,
}

impl WorkspaceKeymap {
    pub(crate) fn command_shortcuts(&self) -> CommandShortcuts<'_> {
        let mut shortcuts = HashMap::new();
        let Some(keymap) = &self.keymap else {
            return CommandShortcuts(shortcuts);
        };
        for (binding, chords) in keymap.bindings() {
            if binding.mode.is_none() && binding.block_type.is_none() {
                shortcuts
                    .entry((binding.action.as_str(), ShortcutArgs::from(&binding.args)))
                    .or_insert(ShortcutLabel::Chords(chords));
            }
        }
        // client.keymap includes this client's effective block keys, including defaults
        // that are absent from the ordered list of explicit bindings.
        for action in &keymap.source.actions {
            for binding in &action.keys {
                if !binding.key.is_empty() {
                    shortcuts
                        .entry((action.name.as_str(), ShortcutArgs::from(&binding.args)))
                        .or_insert(ShortcutLabel::Block(&binding.key));
                }
            }
        }
        CommandShortcuts(shortcuts)
    }

    pub(crate) fn tab_shortcuts(&self, held: Modifiers) -> HashMap<i64, String> {
        let held = keyboard::modifiers(held);
        let mut labels = HashMap::new();
        let Some(keymap) = &self.keymap else {
            return labels;
        };
        for (binding, chords) in keymap.bindings() {
            if let [chord] = chords
                && binding.mode.is_none()
                && binding.action == Builtin::TabGoto.id()
                && chord.modifiers == held
                && let TabCommand::Indexed(index) = TabCommand::indexed(&binding.args)
            {
                labels.entry(index).or_insert_with(|| chord.key_label());
            }
        }
        labels
    }

    pub(crate) fn mode_hint(
        &self,
        available: impl Fn(&str, &Value) -> bool,
    ) -> Option<(String, Vec<String>)> {
        let mode = self.active.last().filter(|m| !m.follows_copy)?;
        let keymap = self.keymap.as_ref()?;
        let from_zellij = keymap.has_zellij_mode(&mode.name);
        if let Some((badge, hints)) = presets::mode_banner(&mode.name, from_zellij) {
            return Some((
                badge.to_owned(),
                hints.iter().map(|s| (*s).to_owned()).collect(),
            ));
        }
        let mut keys = std::collections::BTreeMap::new();
        for (binding, _) in keymap.bindings() {
            if binding.mode.as_deref() == Some(mode.name.as_str())
                && (matches!(
                    Builtin::from_id(&binding.action),
                    Some(
                        Builtin::KeyForward
                            | Builtin::ModeEnter
                            | Builtin::ModeExit
                            | Builtin::ModeExitAll
                    )
                ) || available(&binding.action, &binding.args))
            {
                let key = &binding.keys[0];
                keys.entry(key).or_insert_with(|| {
                    if binding.keys.len() > 1 {
                        format!("{key} …")
                    } else {
                        format!(
                            "{key}  {}",
                            action_title(&binding.action).unwrap_or(&binding.action)
                        )
                    }
                });
            }
        }
        Some((mode.name.to_uppercase(), keys.into_values().collect()))
    }

    pub(crate) fn sequence_hints(&self, available: impl Fn(&str, &Value) -> bool) -> Vec<String> {
        if self.prefix.is_empty() {
            return Vec::new();
        }
        let Some(keymap) = &self.keymap else {
            return Vec::new();
        };
        let mut next = std::collections::BTreeMap::new();
        for depth in (0..=self.active.len()).rev() {
            let mode = depth.checked_sub(1).map(|i| self.active[i].name.as_str());
            for (binding, chords) in keymap.bindings() {
                if binding.mode.as_deref() == mode
                    && binding.keys.len() > self.prefix.len()
                    && self
                        .prefix
                        .iter()
                        .zip(chords)
                        .all(|(stroke, key)| stroke.matches(key))
                    && available(&binding.action, &binding.args)
                {
                    let key = &binding.keys[self.prefix.len()];
                    next.entry(key).or_insert_with(|| {
                        if binding.keys.len() > self.prefix.len() + 1 {
                            format!("{key} …")
                        } else {
                            format!(
                                "{key}  {}",
                                action_title(&binding.action).unwrap_or(&binding.action)
                            )
                        }
                    });
                }
            }
            if !next.is_empty() {
                break;
            }
        }
        next.into_values().collect()
    }

    pub(crate) fn set_copy_mode(&mut self, enabled: bool) {
        if self.active.iter().any(|mode| mode.follows_copy) == enabled {
            return;
        }
        self.reset();
        if enabled {
            self.active.push(ActiveMode {
                name: COPY_MODE.into(),
                once: false,
                follows_copy: true,
            });
        } else {
            self.active.retain(|mode| !mode.follows_copy);
        }
    }
    pub(crate) fn update(&mut self, response: &Option<Arc<ClientKeymap>>) -> bool {
        if match (self.snapshot(), response) {
            (Some(old), Some(new)) => Arc::ptr_eq(old, new) || old == new,
            (None, None) => true,
            _ => false,
        } {
            return false;
        }
        self.keymap = response.as_ref().map(|source| CompiledKeymap {
            source: Arc::clone(source),
            chords: source
                .bindings
                .iter()
                .map(|binding| {
                    binding
                        .keys
                        .iter()
                        .map(|key| KeyChord::parse(key))
                        .collect()
                })
                .collect(),
            repeating_actions: source
                .actions
                .iter()
                .filter(|a| a.repeats)
                .map(|a| a.name.clone())
                .collect(),
        });
        self.active.retain(|active| {
            response
                .as_ref()
                .is_some_and(|map| map.modes.iter().any(|mode| mode.name == active.name))
        });
        self.reset();
        true
    }

    pub(crate) fn snapshot(&self) -> Option<&Arc<ClientKeymap>> {
        self.keymap.as_ref().map(|map| &map.source)
    }

    pub(crate) fn reset(&mut self) {
        self.prefix.clear();
        self.held.clear();
    }

    pub(crate) fn release(&mut self, key: &Keystroke) {
        self.held.remove(&press_id(&key.key));
    }

    pub(crate) fn list_binding(
        &mut self,
        mode: &str,
        event: &KeyDownEvent,
        shift: bool,
        us: bool,
    ) -> Option<Shortcut> {
        let keymap = self.keymap.as_ref()?;
        let stroke = keyboard::event(&event.keystroke, shift, us).stroke();
        if stroke.logical() == "esc" && !self.prefix.is_empty() {
            self.reset();
            return Some(Shortcut::Consumed);
        }
        self.prefix.push(stroke);
        let found = keymap.bindings().find(|(binding, chords)| {
            binding.mode.as_deref() == Some(mode)
                && chords.len() >= self.prefix.len()
                && self
                    .prefix
                    .iter()
                    .zip(chords.iter())
                    .all(|(s, k)| s.matches(k))
        });
        if found.is_some_and(|(_, chords)| chords.len() > self.prefix.len()) {
            return Some(Shortcut::Consumed);
        }
        let incomplete = self.prefix.len() > 1;
        self.prefix.clear();
        // The first list match owns the key even if its arguments are invalid.
        match found {
            Some((binding, _)) => Some(
                ShortcutCandidate::from_binding(binding)
                    .map_or(Shortcut::Consumed, |(_, candidate)| {
                        candidate.into_shortcut()
                    }),
            ),
            None => incomplete.then_some(Shortcut::Consumed),
        }
    }

    pub(crate) fn hint_delay(&self) -> Option<std::time::Duration> {
        if self.prefix.is_empty() || self.force_hints {
            return None;
        }
        self.hint_due?
            .checked_duration_since(std::time::Instant::now())
    }

    pub(crate) fn has_pending_sequence(&self) -> bool {
        !self.prefix.is_empty()
    }

    pub(crate) fn show_hints(&mut self) {
        self.force_hints = true;
    }

    pub(crate) fn hints_forced(&self) -> bool {
        self.force_hints && !self.prefix.is_empty()
    }

    pub(crate) fn resolve(
        &mut self,
        event: &KeyDownEvent,
        shift: bool,
        us: bool,
        available: impl Fn(&ShortcutCandidate<'_>) -> bool,
    ) -> Option<Shortcut> {
        self.resolve_with_copy(event, shift, us, None, || false, available)
    }

    pub(crate) fn resolve_with_copy(
        &mut self,
        event: &KeyDownEvent,
        shift: bool,
        us: bool,
        creator: Option<&str>,
        forward_copy: impl FnOnce() -> bool,
        available: impl Fn(&ShortcutCandidate<'_>) -> bool,
    ) -> Option<Shortcut> {
        let keymap = self.keymap.as_ref()?;
        let id = press_id(&event.keystroke.key);
        let repeating =
            event.is_held || (self.held.contains(&id) && crate::compositor_name() == "X11");
        if repeating && !self.prefix.is_empty() {
            return Some(Shortcut::Consumed);
        }
        let key = keyboard::event(&event.keystroke, shift, us).stroke();
        let escape = key.logical() == "esc" && key.modifiers == rex_keys::Modifiers::default();
        if escape && !self.prefix.is_empty() {
            self.prefix.clear();
            return Some(Shortcut::Consumed);
        }
        if self.prefix.is_empty() {
            self.force_hints = false;
        }
        self.prefix.push(key);
        let mut choice = None;
        for depth in (0..=self.active.len()).rev() {
            let mode = depth.checked_sub(1).map(|i| self.active[i].name.as_str());
            choice = keymap.bindings().find_map(|(binding, chords)| {
                if binding.mode.as_deref() != mode {
                    return None;
                }
                let matches = if let Some(owner) = binding.block_type.as_deref() {
                    Some(owner) == creator
                        && self.prefix.len() == 1
                        && self.prefix[0].matches_block_key(
                            chords,
                            &binding.keys,
                            event.keystroke.key_char.as_deref(),
                        )
                } else {
                    chords.len() >= self.prefix.len()
                        && self.prefix.iter().zip(chords).all(|(s, k)| s.matches(k))
                };
                if !matches {
                    return None;
                }
                let (command, candidate) = ShortcutCandidate::from_binding(binding)?;
                let forward = binding.block_type.is_none() && command == Some(Builtin::KeyForward);
                (forward || available(&candidate)).then_some((binding, command, candidate))
            });
            if choice.is_some() {
                break;
            }
            if let Some(mode) = mode {
                let from_zellij = keymap.has_zellij_mode(mode);
                if presets::is_passthrough_mode(mode, from_zellij) {
                    self.prefix.clear();
                    return None;
                }
                let declaration = keymap.source.modes.iter().find(|m| m.name == mode);
                if escape && mode != COPY_MODE {
                    self.active.pop();
                    self.prefix.clear();
                    self.held.insert(id);
                    return Some(Shortcut::Consumed);
                }
                if mode == COPY_MODE
                    || presets::is_exclusive_mode(mode, from_zellij)
                    || declaration.is_some_and(|m| {
                        m.exclusive
                            || m.blocked.iter().flatten().any(|keys| {
                                self.prefix.len() == keys.len()
                                    && self
                                        .prefix
                                        .iter()
                                        .zip(keys)
                                        .all(|(s, k)| s.matches(&KeyChord::parse(k)))
                            })
                    })
                {
                    self.prefix.clear();
                    self.held.insert(id);
                    return Some(Shortcut::Consumed);
                }
            }
        }
        let Some((binding, command, candidate)) = choice else {
            let incomplete = self.prefix.len() > 1;
            self.prefix.clear();
            if incomplete {
                self.held.insert(id);
            }
            return incomplete.then_some(Shortcut::Consumed);
        };
        if binding.block_type.is_some() {
            // The block gets first refusal, including when a text field is active.
            self.prefix.clear();
            return Some(Shortcut::Forward { prefix: Vec::new() });
        }
        if binding.keys.len() > self.prefix.len() {
            self.hint_due = Some(std::time::Instant::now() + std::time::Duration::from_millis(350));
            self.held.insert(id);
            return Some(Shortcut::Consumed);
        }
        if command == Some(Builtin::KeyHintsShow) && self.prefix.len() > 1 {
            self.prefix.pop();
            self.force_hints = true;
            self.held.insert(id);
            return Some(Shortcut::Consumed);
        }
        self.prefix.clear();
        self.held.insert(id);
        if command == Some(Builtin::PaneCopy)
            && binding.mode.is_none()
            && binding.keys.len() == 1
            && forward_copy()
        {
            return Some(Shortcut::ForwardCopy);
        }
        if repeating
            && !command.is_some_and(Builtin::repeats)
            && !keymap.repeating_actions.contains(&binding.action)
        {
            return Some(Shortcut::Consumed);
        }
        // A one-shot mode only expires after one of its own bindings runs.
        // A binding inherited from a lower layer leaves that mode active.
        if let Some(name) = &binding.mode {
            if presets::exits_mode(name, &binding.action, binding.source.as_deref()) {
                self.active.retain(|m| m.follows_copy);
            } else if let Some(i) = self.active.iter().rposition(|m| m.name == *name)
                && self.active[i].once
                && !(command == Some(Builtin::ModeExit) && i + 1 == self.active.len())
            {
                self.active.remove(i);
            }
        }
        let result = match command {
            Some(Builtin::KeyForward) => Shortcut::Forward {
                prefix: binding.keys[..binding.keys.len() - 1].to_vec(),
            },
            Some(Builtin::ModeEnter) => {
                if let Some(name) = binding.args["name"].as_str()
                    && keymap.source.modes.iter().any(|m| m.name == name)
                {
                    if binding.args["replace"].as_bool() == Some(true) {
                        self.active.retain(|m| m.follows_copy);
                    }
                    self.active.push(ActiveMode {
                        name: name.to_owned(),
                        once: binding.args["once"].as_bool().unwrap_or(false),
                        follows_copy: false,
                    });
                }
                Shortcut::Consumed
            }
            Some(Builtin::ModeExit) => {
                self.active.pop();
                Shortcut::Consumed
            }
            Some(Builtin::ModeExitAll) => {
                self.active.clear();
                Shortcut::Consumed
            }
            _ => candidate.into_shortcut(),
        };
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, Builtin, COPY_MODE, ClientKeymap, Command, KeyDownEvent, Keystroke, SessionCommand,
        Shortcut, ShortcutCandidate, TabCommand, Value, WorkspaceKeymap, action_title,
    };
    use crate::action_catalog::{default_keymap_request, keymap_request};
    use rex_commands::{
        Command::{Pane, Terminal},
        copy::{CopyAction, CopyCommand, Motion},
        direction::Direction,
        files::{FileCommand, FileOperation},
        navigation::selected_session,
        pane::{PaneCommand, PaneDirection::Fixed},
        terminal::TerminalCommand::{self, CopyMode},
    };
    use rex_config::preferences::KeybindPreset;
    use serde_json::json;

    fn default_map() -> WorkspaceKeymap {
        let defaults = default_keymap_request().resolve_local();
        let mut map = WorkspaceKeymap::default();
        map.update(&Some(Arc::new(defaults)));
        map
    }

    fn keymap(value: Value) -> Option<Arc<ClientKeymap>> {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn command_shortcuts_follow_merged_order_and_match_action_arguments() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings": [
            {"keys":["ctrl+f10"],"action":"client.tab.new","source":"recorded-shortcuts"},
            {"keys":["cmd+t"],"action":"client.tab.new","source":"default"},
            {"keys":["ctrl+b","[KeyC]"],"action":"session.switch","args":{}},
            {"keys":["super+[Digit3]"],"action":"client.tab.goto","args":{"index":3}},
            {"keys":["cmd+,"],"action":"client.settings"},
            {"keys":["ctrl+1"],"action":"session.select","args":{"session_id":"one"}},
            {"keys":["ctrl+2"],"action":"session.select","args":{"session_id":"two","extra":true}},
            {"keys":["ctrl+3"],"action":"client.custom_action.run","args":{"id":"build"}},
            {"keys":["f"],"action":"pane.copy_mode.find","mode":"copy_mode"}
        ]})));
        let shortcuts = map.command_shortcuts();
        let sessions = shortcuts.session_labels();
        assert_eq!(sessions.get("one").map(String::as_str), Some("Ctrl+1"));
        assert!(!sessions.contains_key("two"));
        assert_eq!(
            shortcuts
                .label(
                    "client.custom_action.run",
                    super::ShortcutArgs::Text("id", "build")
                )
                .as_deref(),
            Some("Ctrl+3")
        );
        for (action, args, expected) in [
            ("client.tab.new", Value::Null, Some("Ctrl+F10")),
            ("session.switch", Value::Null, Some("Ctrl+B, C")),
            ("client.tab.goto", json!({"index":3}), Some("Super+3")),
            ("client.tab.goto", Value::Null, None),
            ("client.settings", json!({}), Some("Super+Comma")),
            ("pane.copy_mode.find", Value::Null, None),
        ] {
            assert_eq!(shortcuts.label(action, &args).as_deref(), expected);
        }
    }

    fn key(text: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(text).unwrap(),
            is_held: false,
        }
    }

    #[test]
    fn block_keys_match_modified_characters_and_page_aliases() {
        for (wire, input, text, matches) in [
            ("pgup", "pageup", None, true),
            ("pgdown", "pagedown", None, true),
            ("ctrl+f", "ctrl-f", Some("\u{6}"), true),
            ("alt+f", "alt-f", Some("ƒ"), true),
            ("shift+g", "shift-g", Some("G"), true),
            ("shift+g", "g", Some("g"), false),
            ("ctrl+shift+f", "ctrl-shift-f", Some("\u{6}"), true),
            ("ctrl+?", "ctrl-shift-/", None, true),
            ("ctrl+?", "ctrl-/", None, false),
            ("ctrl+/", "ctrl-shift-/", None, false),
            ("g", "shift-g", Some("G"), false),
            ("G", "g", Some("g"), false),
        ] {
            let mut map = WorkspaceKeymap::default();
            map.update(&keymap(
                json!({"bindings":[{"keys":[wire],"action":"demo.go","block_type":"demo"}]}),
            ));
            let mut event = key(input);
            event.keystroke.key_char = text.map(str::to_owned);
            let result =
                map.resolve_with_copy(&event, false, true, Some("demo"), || false, |_| true);
            assert_eq!(
                matches!(result, Some(Shortcut::Forward { .. })),
                matches,
                "{wire} / {input}"
            );
        }
    }

    #[test]
    fn block_key_labels_use_client_formatting_and_preserve_letter_case() {
        for (key, expected) in [
            ("g", "g"),
            ("G", "G"),
            ("esc", "Esc"),
            ("enter", "Enter"),
            ("pgup", "Page Up"),
            ("pgdown", "Page Down"),
            ("shift+tab", "Shift+Tab"),
            ("ctrl+shift+tab", "Ctrl+Shift+Tab"),
        ] {
            let mut map = WorkspaceKeymap::default();
            map.update(&keymap(
                json!({"actions":[{"name":"action","keys":[{"key":key}]}]}),
            ));
            assert_eq!(
                map.command_shortcuts()
                    .label("action", &json!({}))
                    .as_deref(),
                Some(expected)
            );
        }
    }

    #[test]
    fn read_only_block_does_not_hide_client_find() {
        let mut map = WorkspaceKeymap::default();
        let snapshot = keymap(json!({"bindings":[
            {"keys":["ctrl+f"],"block_type":"demo","action":"demo.filter","args":{"scope":"all"}},
            {"keys":["ctrl+f"],"action":"client.find.open"}
        ]}));
        map.update(&snapshot);
        let rejected = &snapshot.as_ref().unwrap().bindings[0];
        let shortcut = map.resolve_with_copy(
            &key("ctrl-f"),
            false,
            true,
            Some("demo"),
            || false,
            |candidate| match candidate {
                ShortcutCandidate::Binding(binding) => {
                    assert!(std::ptr::eq(*binding, rejected));
                    false
                }
                ShortcutCandidate::SelectSession(_) | ShortcutCandidate::Builtin(..) => false,
                ShortcutCandidate::Command(command) => {
                    matches!(command, Terminal(TerminalCommand::FindOpen))
                }
            },
        );
        assert_eq!(
            shortcut,
            Some(Shortcut::Command(Terminal(TerminalCommand::FindOpen)))
        );
    }

    #[test]
    fn block_keys_preserve_case_and_only_shadow_later_bindings_in_their_block() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({
            "bindings":[
                {"keys":["G"],"block_type":"demo","action":"demo.go"},
                {"keys":["?"],"block_type":"demo","action":"demo.help"},
                {"keys":["ctrl+f"],"block_type":"demo","action":"demo.filter"},
                {"keys":["ctrl+f"],"action":"client.find.open"},
                {"keys":["g"],"action":"session.switch"}
            ],
            "actions":[
                {"name":"demo.go","keys":[{"key":"G"},{"key":"home"}]},
                {"name":"demo.help","keys":[{"key":"?"}]},
                {"name":"demo.view","keys":[{"key":"h","args":{"view":"hex"}}]}
            ]
        })));
        let labels = map.command_shortcuts();
        assert_eq!(labels.label("demo.go", &Value::Null).as_deref(), Some("G"));
        assert_eq!(
            labels.label("demo.help", &Value::Null).as_deref(),
            Some("?")
        );
        assert_eq!(labels.label("demo.view", &Value::Null), None);
        assert_eq!(
            labels.label("demo.view", &json!({"view":"hex"})).as_deref(),
            Some("h")
        );
        let mut resolve = |mut event: KeyDownEvent, text: Option<&str>, creator| {
            event.keystroke.key_char = text.map(str::to_owned);
            let result =
                map.resolve_with_copy(&event, false, true, Some(creator), || false, |_| true);
            map.release(&event.keystroke);
            result
        };
        for (input, text) in [
            ("shift-g", Some("G")),
            ("shift-/", Some("?")),
            ("ctrl-f", None),
        ] {
            assert_eq!(
                resolve(key(input), text, "demo"),
                Some(Shortcut::Forward { prefix: vec![] })
            );
        }
        assert!(matches!(
            resolve(key("g"), Some("g"), "demo"),
            Some(Shortcut::Builtin(Builtin::SessionSwitch, _))
        ));
        assert_eq!(
            resolve(key("ctrl-f"), None, "other"),
            Some(Shortcut::Command(Terminal(TerminalCommand::FindOpen)))
        );
    }

    fn press(map: &mut WorkspaceKeymap, event: &KeyDownEvent) -> Option<Shortcut> {
        let result = map.resolve(event, event.keystroke.modifiers.shift, true, |_| true);
        map.release(&event.keystroke);
        result
    }

    #[test]
    fn rex_merges_each_mac_terminal_shortcut_without_a_shadowing_binding() -> anyhow::Result<()> {
        use crate::workspace::workspace_worker::test_server::Server;
        let server = Server::start()?;
        let merged: ClientKeymap = serde_json::from_str(&server.rex(&[
            "api",
            "call",
            "client.keymap",
            &serde_json::to_string(&default_keymap_request())?,
        ])?)?;
        for (trigger, chord) in [
            ("alt+left", "alt+b"),
            ("alt+right", "alt+f"),
            ("cmd+left", "ctrl+a"),
            ("cmd+right", "ctrl+e"),
            ("cmd+backspace", "ctrl+u"),
        ] {
            let mut matches = merged
                .bindings
                .iter()
                .filter(|binding| binding.mode.is_none() && binding.keys == [trigger]);
            let entry = matches
                .next()
                .unwrap_or_else(|| panic!("missing {trigger}"));
            assert_eq!(entry.action, "pane.send_key", "{trigger}");
            assert_eq!(entry.args["key"], chord, "{trigger}");
            assert!(matches.next().is_none(), "conflicting {trigger} binding");
        }
        Ok(())
    }

    #[test]
    fn send_key_and_prompt_defaults_resolve_to_mac_actions() {
        let mut map = default_map();
        for (chord, command) in [
            ("super-backspace", TerminalCommand::SendKey("ctrl+u".into())),
            ("super-left", TerminalCommand::SendKey("ctrl+a".into())),
            ("super-right", TerminalCommand::SendKey("ctrl+e".into())),
            ("alt-left", TerminalCommand::SendKey("alt+b".into())),
            ("alt-right", TerminalCommand::SendKey("alt+f".into())),
            ("super-up", TerminalCommand::JumpPrompt { previous: true }),
            (
                "super-down",
                TerminalCommand::JumpPrompt { previous: false },
            ),
        ] {
            assert_eq!(
                press(&mut map, &key(chord)),
                Some(Shortcut::Command(Terminal(command))),
                "{chord}"
            );
        }
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+l"],"action":"pane.send_key","args":{"key":"ctrl+l"}},
            {"keys":["ctrl+m"],"action":"pane.send_key","args":{"key":false}},
            {"keys":["ctrl+n"],"action":"pane.send_key"}
        ]})));
        assert_eq!(
            press(&mut map, &key("ctrl-l")),
            Some(Shortcut::Command(Terminal(TerminalCommand::SendKey(
                "ctrl+l".into()
            ))))
        );
        assert_eq!(
            press(&mut map, &key("ctrl-m")),
            Some(Shortcut::Command(Terminal(TerminalCommand::MissingKey)))
        );
        assert_eq!(
            press(&mut map, &key("ctrl-n")),
            Some(Shortcut::Command(Terminal(TerminalCommand::PromptForKey)))
        );
    }

    #[test]
    fn file_binding_checks_and_dispatches_the_same_host_path() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[{
            "keys":["ctrl+i"], "action":Builtin::PaneInsertPath.id(),
            "args":{"path":"./example.rs"}
        }]})));
        let expected = Command::File(FileCommand::Path {
            operation: FileOperation::InsertPath,
            path: Some("./example.rs".into()),
        });
        assert_eq!(
            map.resolve(&key("ctrl-i"), false, true, |candidate| {
                matches!(candidate, ShortcutCandidate::Command(command) if command == &expected)
            }),
            Some(Shortcut::Command(expected))
        );
    }

    #[test]
    fn malformed_host_binding_reports_the_error_only_in_a_writable_window() {
        use rex_commands::host::HostCommand;
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+f"],"action":"session.new.on_host","args":{"host":null}},
            {"keys":["ctrl+f"],"action":"client.find.open"}
        ]})));
        let event = key("ctrl-f");
        let read_only = map.resolve(&event, false, true, |candidate| match candidate {
            ShortcutCandidate::Command(Command::Host(command)) => command.allowed_in_read_only(),
            _ => true,
        });
        assert_eq!(
            read_only,
            Some(Shortcut::Command(Terminal(TerminalCommand::FindOpen)))
        );
        map.release(&event.keystroke);
        assert!(matches!(
            press(&mut map, &event),
            Some(Shortcut::Command(Command::Host(HostCommand::NewSession {
                target: Err(message), ..
            }))) if message == "Choose a remote host"
        ));
    }

    #[test]
    fn invalid_scroll_counts_do_not_shadow_valid_bindings() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"keys":["j"],"action":"client.scroll.lines","args":{"count":0.5}},
            {"keys":["j"],"action":"client.scroll.pages","args":{"count":0.5}}
        ]})));
        let mut event = key("j");
        event.is_held = true;
        assert_eq!(
            press(&mut map, &event),
            Some(Shortcut::Command(Terminal(TerminalCommand::ScrollPages(
                0.5
            ))))
        );
    }

    #[test]
    fn invalid_list_bindings_consume_the_key_before_other_bindings_or_text_input() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"mode":"palette","keys":["j"],"action":"client.scroll.pages","args":{"count":"bad"}},
            {"mode":"palette","keys":["j"],"action":"client.scroll.lines","args":{"count":2}},
            {"mode":"palette","keys":["k"],"action":"client.scroll.lines","args":{"count":0.5}},
            {"mode":"palette","keys":["l"],"action":"client.scroll.lines","args":{"count":2}}
        ]})));
        for input in ["j", "k"] {
            assert_eq!(
                map.list_binding("palette", &key(input), false, true),
                Some(Shortcut::Consumed),
                "{input}"
            );
        }
        assert_eq!(
            map.list_binding("palette", &key("l"), false, true),
            Some(Shortcut::Command(Terminal(TerminalCommand::ScrollLines(2))))
        );
    }

    #[test]
    fn readonly_pane_shortcuts() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"keys":["j"],"action":"pane.focus.down"},
            {"keys":["j"],"action":"pane.focus_next"},
            {"keys":["k"],"action":"pane.close"},
            {"keys":["k"],"action":"pane.copy_id"}
        ]})));
        for (input, expected) in [
            ("j", PaneCommand::Cycle { previous: false }),
            ("k", PaneCommand::CopyId),
        ] {
            assert_eq!(
                map.resolve(&key(input), false, true, |shortcut| {
                    matches!(shortcut, ShortcutCandidate::Command(Pane(command)) if !command.requires_writer())
                }),
                Some(Shortcut::Command(Pane(expected)))
            );
        }
    }

    #[test]
    fn session_prefix_borrows_id() {
        let snapshot = keymap(json!({"bindings":[
            {"keys":["ctrl+b","s"],"action":"session.select","args":{"session_id":"dev","extra":true}}
        ]}));
        let mut map = WorkspaceKeymap::default();
        map.update(&snapshot);
        let id = selected_session(&snapshot.as_ref().unwrap().bindings[0].args).unwrap();
        let eligible = |candidate: &ShortcutCandidate<'_>| {
            let ShortcutCandidate::SelectSession(selected) = candidate else {
                return false;
            };
            std::ptr::eq(*selected, id)
        };
        assert_eq!(
            map.resolve(&key("ctrl-b"), false, true, eligible),
            Some(Shortcut::Consumed)
        );
        assert_eq!(
            map.resolve(&key("s"), false, true, eligible),
            Some(Shortcut::Command(Command::Session(SessionCommand::Select(
                "dev".into()
            ))))
        );
    }

    #[test]
    fn navigation_session_shortcuts() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"keys":["h"],"action":"session.select","args":{"session_id":"dev"}},
            {"keys":["j"],"action":"session.next"},
            {"keys":["k"],"action":"session.refresh"},
            {"keys":["l"],"action":"client.tab.previous"}
        ]})));
        for (key_name, expected) in [
            ("h", Command::Session(SessionCommand::Select("dev".into()))),
            (
                "j",
                Command::Session(SessionCommand::Cycle { previous: false }),
            ),
            ("k", Command::Session(SessionCommand::Refresh)),
            ("l", Command::Tab(TabCommand::Adjacent { previous: true })),
        ] {
            assert_eq!(
                press(&mut map, &key(key_name)),
                Some(Shortcut::Command(expected))
            );
        }
    }

    #[test]
    fn mac_defaults_match_physical_digits_and_leave_ctrl_c_for_terminal() {
        let mut map = default_map();
        assert_eq!(
            press(&mut map, &key("super-3")),
            Some(Shortcut::Command(Command::Tab(TabCommand::Indexed(3))))
        );
        let copy = key("ctrl-c");
        assert_eq!(
            map.resolve(&copy, false, true, |shortcut| !matches!(
                shortcut,
                ShortcutCandidate::Command(Terminal(TerminalCommand::Copy))
            )),
            None
        );
        assert_eq!(
            press(&mut map, &copy),
            Some(Shortcut::Command(Terminal(TerminalCommand::Copy)))
        );
        assert_eq!(
            press(&mut map, &key("ctrl-v")),
            Some(Shortcut::Command(Terminal(TerminalCommand::Paste)))
        );
        assert_eq!(
            press(&mut map, &key("super-shift-d")),
            Some(Shortcut::Command(Pane(PaneCommand::Split(Fixed(
                Direction::Down
            )))))
        );
    }

    #[test]
    fn remapped_copy_wins_before_forwarding_without_a_selection() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+shift+t"],"action":"pane.copy"},
            {"keys":["ctrl+shift+t"],"action":"client.tab.new"},
            {"keys":["ctrl+c"],"action":"pane.copy"},
            {"keys":["ctrl+g","c"],"action":"pane.copy"}
        ]})));
        for source in ["ctrl-shift-t", "ctrl-c"] {
            let event = key(source);
            assert_eq!(
                map.resolve_with_copy(&event, false, true, None, || true, |_| true),
                Some(Shortcut::ForwardCopy)
            );
            map.release(&event.keystroke);
            assert_eq!(
                press(&mut map, &event),
                Some(Shortcut::Command(Terminal(TerminalCommand::Copy)))
            );
        }
        assert_eq!(press(&mut map, &key("ctrl-g")), Some(Shortcut::Consumed));
        assert_eq!(
            map.resolve_with_copy(&key("c"), false, true, None, || true, |_| true),
            Some(Shortcut::Command(Terminal(TerminalCommand::Copy)))
        );
    }

    #[test]
    fn merged_overrides_prefixes_and_mode_stack_determine_the_action() {
        let mut map = WorkspaceKeymap::default();
        let data = json!({
            "bindings":[
                {"keys":["cmd+d"],"action":"unavailable"},
                {"keys":["cmd+d"],"action":"client.mode.enter","args":{"name":"resize","once":true}},
                {"keys":["h"],"action":"pane.zoom","mode":"resize"},
                {"keys":["ctrl+b","x"],"action":"client.key.forward"}
            ],
            "modes":[{"name":"resize","exclusive":true}],
        });
        let data = keymap(data);
        assert!(map.update(&data));
        let enter = key("super-d");
        assert_eq!(
            map.resolve(&enter, false, true, |shortcut| {
                !matches!(shortcut, ShortcutCandidate::Binding(binding) if binding.action == "unavailable")
            }),
            Some(Shortcut::Consumed)
        );
        map.release(&enter.keystroke);
        assert_eq!(
            press(&mut map, &key("h")),
            Some(Shortcut::Command(Pane(PaneCommand::Zoom)))
        );
        assert_eq!(press(&mut map, &key("h")), None);
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        // Reusing a snapshot and receiving an identical refresh both keep the prefix.
        assert!(Arc::ptr_eq(map.snapshot().unwrap(), data.as_ref().unwrap()));
        assert!(!map.update(&data));
        let refreshed = data.as_deref().cloned().map(Arc::new);
        assert!(!map.update(&refreshed));
        assert_eq!(
            press(&mut map, &key("x")),
            Some(Shortcut::Forward {
                prefix: vec!["ctrl+b".into()]
            })
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("escape")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("x")), None);
        map.update(&keymap(json!({"bindings": []})));
        assert_eq!(press(&mut map, &key("super-d")), None);
    }

    #[test]
    fn list_bindings_are_local_to_the_open_list_and_leave_search_typing_alone() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"mode":"palette", "keys":["j"],"action":"client.list.next"},
            {"mode":"activity", "keys":["k"],"action":"client.list.previous"},
            {"keys":["j"],"action":"pane.close"}
        ]})));
        assert_eq!(
            map.list_binding("palette", &key("j"), false, true),
            Some(Shortcut::Builtin(Builtin::ListNext, Value::Null))
        );
        assert_eq!(map.list_binding("switcher", &key("j"), false, true), None);
        assert_eq!(map.list_binding("palette", &key("a"), false, true), None);
        assert_eq!(
            press(&mut map, &key("j")),
            Some(Shortcut::Command(Pane(PaneCommand::Close)))
        );
    }

    #[test]
    fn opening_key_hints_keeps_the_sequence_pending() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+b","h"],"action":"client.key_hints.show"},
            {"keys":["ctrl+b","x"],"action":"pane.close"}
        ]})));
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("h")), Some(Shortcut::Consumed));
        assert!(map.hints_forced());
        assert_eq!(
            press(&mut map, &key("x")),
            Some(Shortcut::Command(Pane(PaneCommand::Close)))
        );
        assert!(!map.hints_forced());
    }

    #[test]
    fn sequence_hints_only_render_available_next_keys_after_a_prefix() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"keys":["ctrl+b","h"],"action":"pane.zoom"},
            {"keys":["ctrl+b","z","u"],"action":"pane.focus.up"},
            {"keys":["ctrl+b","q"],"action":"pane.close"}
        ]})));
        assert!(map.sequence_hints(|_, _| true).is_empty());
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        let hints = map.sequence_hints(|a, _| a != "pane.close");
        assert_eq!(
            hints,
            [
                format!("h  {}", action_title("pane.zoom").unwrap()),
                "z …".to_string()
            ]
        );
        press(&mut map, &key("h"));
        assert!(map.sequence_hints(|_, _| true).is_empty());
    }

    #[test]
    fn copy_mode_keys_are_scoped_to_the_active_pane_and_zero_can_start_a_line() {
        let run = |command| {
            Some(Shortcut::Command(Terminal(CopyMode(CopyAction::Run {
                command,
                count: None,
            }))))
        };
        let mut map = default_map();
        assert_eq!(press(&mut map, &key("h")), None);
        assert_eq!(
            press(&mut map, &key("super-shift-c")),
            run(CopyCommand::Enter)
        );
        map.set_copy_mode(true);
        let mut left = key("h");
        for held in [false, true] {
            left.is_held = held;
            assert_eq!(
                press(&mut map, &left),
                run(CopyCommand::Move {
                    motion: Motion::Left,
                    extend: false,
                })
            );
        }
        assert_eq!(press(&mut map, &key("x")), Some(Shortcut::Consumed));
        let mut zero = key("0");
        let zero_count = Terminal(CopyMode(CopyAction::Count(Some(0))));
        assert_eq!(
            map.resolve(&zero, false, true, |shortcut| {
                !matches!(shortcut, ShortcutCandidate::Command(command) if command == &zero_count)
            }),
            run(CopyCommand::Move {
                motion: Motion::LineStart,
                extend: false,
            })
        );
        map.release(&zero.keystroke);
        assert_eq!(press(&mut map, &zero), Some(Shortcut::Command(zero_count)));
        zero.is_held = true;
        assert_eq!(press(&mut map, &zero), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("escape")), run(CopyCommand::Exit));
        map.set_copy_mode(false);
        assert_eq!(press(&mut map, &key("h")), None);
    }

    #[test]
    fn invalid_copy_digit_can_fall_through_without_becoming_zero() {
        let mut map = WorkspaceKeymap::default();
        map.update(&keymap(json!({"bindings":[
            {"mode":COPY_MODE, "keys":["q"], "action":Builtin::PaneCopyModeCount.id(), "args":{"digit":10}},
            {"mode":COPY_MODE, "keys":["q"], "action":Builtin::PaneCopyModeExit.id()}
        ]})));
        map.set_copy_mode(true);
        let quit = key("q");
        let invalid = Shortcut::Command(Terminal(CopyMode(CopyAction::Count(None))));
        assert_eq!(press(&mut map, &quit), Some(invalid));
        assert_eq!(
            map.resolve(&quit, false, true, |shortcut| {
                !matches!(
                    shortcut,
                    ShortcutCandidate::Command(Terminal(CopyMode(CopyAction::Count(None))))
                )
            }),
            Some(Shortcut::Command(Terminal(CopyMode(CopyAction::Run {
                command: CopyCommand::Exit,
                count: None,
            }))))
        );
    }

    #[test]
    fn tmux_and_zellij_presets_merge_cleanly_with_super_defaults() -> anyhow::Result<()> {
        use crate::workspace::workspace_worker::test_server::Server;
        use rex_commands::{
            Command::Float,
            floating::{Adjustment, FloatCommand},
        };
        let server = Server::start()?;
        let merge = |preset: KeybindPreset| -> anyhow::Result<Arc<ClientKeymap>> {
            let merged: ClientKeymap = serde_json::from_str(&server.rex(&[
                "api",
                "call",
                "client.keymap",
                &serde_json::to_string(&keymap_request(preset))?,
            ])?)?;
            assert!(
                merged.diagnostics.is_empty(),
                "unexpected diagnostics for {preset:?}: {:?}",
                merged.diagnostics
            );
            Ok(Arc::new(merged))
        };

        // tmux preset: Ctrl+B sequences alongside Super defaults.
        let mut map = WorkspaceKeymap::default();
        map.update(&Some(merge(KeybindPreset::Tmux)?));
        assert_eq!(
            press(&mut map, &key("super-d")),
            Some(Shortcut::Command(Pane(PaneCommand::Split(Fixed(
                Direction::Right
            )))))
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert!(!map.sequence_hints(|_, _| true).is_empty());
        assert_eq!(
            press(&mut map, &key("c")),
            Some(Shortcut::Builtin(Builtin::TabNew, Value::Null))
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("shift-5")),
            Some(Shortcut::Command(Pane(PaneCommand::Split(Fixed(
                Direction::Right
            )))))
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("shift-'")),
            Some(Shortcut::Command(Pane(PaneCommand::Split(Fixed(
                Direction::Down
            )))))
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("ctrl-b")),
            Some(Shortcut::Command(Terminal(TerminalCommand::SendKey(
                "ctrl+b".into()
            ))))
        );
        assert_eq!(press(&mut map, &key("ctrl-b")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("0")),
            Some(Shortcut::Command(Command::Tab(TabCommand::Indexed(-1))))
        );

        // Zellij preset: modal tables, direct switching, auto-exit, locked passthrough,
        // Alt quick-nav, and Super defaults intact.
        map.update(&Some(merge(KeybindPreset::Zellij)?));
        assert_eq!(
            press(&mut map, &key("super-t")),
            Some(Shortcut::Builtin(Builtin::TabNew, Value::Null))
        );
        assert_eq!(
            press(&mut map, &key("alt-left")),
            Some(Shortcut::Command(Pane(PaneCommand::Focus(Fixed(
                Direction::Left
            )))))
        );
        // Alt+f creates a floating pane when none exist and toggles them once present.
        let alt_f = key("alt-f");
        assert_eq!(
            map.resolve(&alt_f, false, true, |shortcut| {
                !matches!(
                    shortcut,
                    ShortcutCandidate::Command(Float(FloatCommand::MinimizeAll))
                )
            }),
            Some(Shortcut::Command(Float(FloatCommand::New)))
        );
        map.release(&alt_f.keystroke);
        assert_eq!(
            press(&mut map, &key("alt-f")),
            Some(Shortcut::Command(Float(FloatCommand::MinimizeAll)))
        );

        // Restricted availability (e.g. Find bar) does not trigger Zellij mode entry.
        let ctrl_p = key("ctrl-p");
        assert_eq!(
            map.resolve(&ctrl_p, false, true, |shortcut| {
                matches!(
                    shortcut,
                    ShortcutCandidate::Command(Terminal(TerminalCommand::FindNext { .. }))
                )
            }),
            None
        );
        map.release(&ctrl_p.keystroke);

        // Pane mode: exclusive, focus stays in mode, split exits back to Normal.
        assert_eq!(press(&mut map, &key("ctrl-p")), Some(Shortcut::Consumed));
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("PANE".into())
        );
        assert_eq!(press(&mut map, &key("a")), Some(Shortcut::Consumed));
        assert_eq!(
            press(&mut map, &key("h")),
            Some(Shortcut::Command(Pane(PaneCommand::Focus(Fixed(
                Direction::Left
            )))))
        );
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("PANE".into())
        );
        assert_eq!(
            press(&mut map, &key("r")),
            Some(Shortcut::Command(Pane(PaneCommand::Split(Fixed(
                Direction::Right
            )))))
        );
        assert!(map.mode_hint(|_, _| true).is_none());

        // Direct mode switching replaces instead of stacking: Ctrl+p -> Ctrl+t -> Esc -> Normal.
        assert_eq!(press(&mut map, &key("ctrl-p")), Some(Shortcut::Consumed));
        assert_eq!(press(&mut map, &key("ctrl-t")), Some(Shortcut::Consumed));
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("TAB".into())
        );
        assert_eq!(press(&mut map, &key("escape")), Some(Shortcut::Consumed));
        assert!(map.mode_hint(|_, _| true).is_none());

        // Resize mode repeats pane.resize when key is held.
        assert_eq!(press(&mut map, &key("ctrl-n")), Some(Shortcut::Consumed));
        let mut held_l = key("l");
        let resize = Some(Shortcut::Command(Float(FloatCommand::Adjust {
            direction: Direction::Right,
            pixels: 5.,
            operation: Adjustment::Resize { percent: Some(5.) },
        })));
        assert_eq!(map.resolve(&held_l, false, true, |_| true), resize);
        held_l.is_held = true;
        assert_eq!(map.resolve(&held_l, false, true, |_| true), resize);
        map.release(&held_l.keystroke);
        assert_eq!(press(&mut map, &key("enter")), Some(Shortcut::Consumed));
        assert!(map.mode_hint(|_, _| true).is_none());

        // Locked mode passes every key (including Esc, Ctrl+p, Alt+h, Super+d) to the PTY
        // until Ctrl+g unlocks it.
        assert_eq!(press(&mut map, &key("ctrl-g")), Some(Shortcut::Consumed));
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("LOCKED".into())
        );
        for passthrough in ["escape", "ctrl-p", "alt-h", "super-d", "a"] {
            assert_eq!(press(&mut map, &key(passthrough)), None, "{passthrough}");
        }
        assert_eq!(
            map.mode_hint(|_, _| true).map(|(badge, _)| badge),
            Some("LOCKED".into())
        );
        assert_eq!(press(&mut map, &key("ctrl-g")), Some(Shortcut::Consumed));
        assert!(map.mode_hint(|_, _| true).is_none());
        assert_eq!(press(&mut map, &key("ctrl-p")), Some(Shortcut::Consumed));

        // Switching back to Default clears active preset modes.
        map.update(&Some(merge(KeybindPreset::Default)?));
        assert!(map.mode_hint(|_, _| true).is_none());
        assert_eq!(press(&mut map, &key("ctrl-p")), None);
        Ok(())
    }
}
