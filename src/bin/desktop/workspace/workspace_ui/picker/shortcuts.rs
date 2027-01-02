//! Shortcut editing keeps the selected action and its arguments through recording.
use super::{Chrome, Picker, Sheet, WorkspaceUi, choice_list, choice_row};
use crate::{
    config::shortcuts::{self, Edit},
    platform::keyboard,
};
use gpui::{AnyElement, Context, KeyDownEvent, div, prelude::*, rgb};
use rex_api::workspace::keymap::{ActionDecl, KeyBinding};
use rex_keys::recording::RecordOutcome;
use serde_json::Value;
use std::{cell::Cell, collections::HashSet};

#[derive(PartialEq)]
pub(in crate::workspace::workspace_ui) struct Target {
    action: String,
    args: Value,
}

impl Target {
    pub(super) fn save(self, edit: Edit, cx: &mut Context<WorkspaceUi>) {
        let save = shortcuts::save_background(self.action, self.args, edit, cx);
        cx.spawn(async move |view, cx| {
            if let Err(error) = save.await {
                let _ = view.update(cx, |view, cx| {
                    view.connection_notice(Some(format!("{error:#}")), cx)
                });
            }
        })
        .detach();
    }
}

#[derive(Default, PartialEq)]
pub(in crate::workspace::workspace_ui) enum ShortcutDialog {
    #[default]
    Actions,
    Bindings(Target),
    Recording {
        target: Target,
        keys: Vec<String>,
        error: Option<&'static str>,
    },
}

pub(super) enum Row {
    Select(Target),
    Record,
    Remove(Vec<String>),
    Reset,
}

pub(super) enum Update {
    Show(ShortcutDialog),
    Save(Target, Edit),
    Cancel,
    Changed,
    Ignored,
}

impl ShortcutDialog {
    pub(super) fn hint(&self) -> &'static str {
        match self {
            Self::Actions => "Change Shortcut · Choose a command…",
            Self::Bindings(_) => "Change Shortcut…",
            Self::Recording { .. } => "Record Shortcut",
        }
    }

    pub(super) fn rows<'a>(
        &self,
        query: &str,
        actions: impl Iterator<Item = &'a ActionDecl>,
        bindings: &[KeyBinding],
    ) -> Vec<(String, Row)> {
        let mut rows = Vec::new();
        match self {
            Self::Actions => {
                let mut seen = HashSet::new();
                for action in actions {
                    let name = &action.name;
                    let label = action
                        .title
                        .as_ref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(name);
                    if !action.requires_args() && seen.insert((name, &Value::Null)) {
                        rows.push((
                            label.clone(),
                            Row::Select(Target {
                                action: name.clone(),
                                args: Value::Null,
                            }),
                        ));
                    }
                    for binding in bindings
                        .iter()
                        .filter(|b| b.action == *name && b.mode.is_none())
                    {
                        let args = &binding.args;
                        if !args.is_null() && seen.insert((name, args)) {
                            rows.push((
                                format!("{label} {args}"),
                                Row::Select(Target {
                                    action: name.clone(),
                                    args: args.clone(),
                                }),
                            ));
                        }
                    }
                }
            }
            Self::Bindings(target) => {
                rows.push(("Record New Shortcut…".into(), Row::Record));
                for binding in bindings.iter().filter(|b| {
                    b.action == target.action && b.args == target.args && b.mode.is_none()
                }) {
                    let keys = binding.keys.join(" ");
                    if !keys.is_empty() {
                        rows.push((format!("Remove {keys}"), Row::Remove(binding.keys.clone())));
                    }
                }
                rows.push(("Reset Recorded Shortcuts".into(), Row::Reset));
            }
            Self::Recording { .. } => return rows,
        }
        let query = query.to_lowercase();
        rows.retain(|(title, _)| title.to_lowercase().contains(&query));
        rows
    }

    pub(super) fn choose(&mut self, row: Row) -> Update {
        match (std::mem::take(self), row) {
            (Self::Actions, Row::Select(target)) => Update::Show(Self::Bindings(target)),
            (Self::Bindings(target), Row::Record) => Update::Show(Self::Recording {
                target,
                keys: Vec::new(),
                error: None,
            }),
            (Self::Bindings(target), Row::Remove(keys)) => Update::Save(target, Edit::Remove(keys)),
            (Self::Bindings(target), Row::Reset) => Update::Save(target, Edit::Reset),
            (current, _) => {
                *self = current;
                Update::Ignored
            }
        }
    }

    pub(super) fn record(&mut self, event: &KeyDownEvent, shift: bool, us: bool) -> Option<Update> {
        let Self::Recording { keys, error, .. } = self else {
            return None;
        };
        match keyboard::event(&event.keystroke, shift, us).record(keys, event.is_held, false) {
            RecordOutcome::Cancel => return Some(Update::Cancel),
            RecordOutcome::Save if keys.is_empty() => *error = Some("Record at least one key."),
            RecordOutcome::Save => {
                let Self::Recording { target, keys, .. } = std::mem::take(self) else {
                    unreachable!()
                };
                return Some(Update::Save(target, Edit::Bind(keys)));
            }
            RecordOutcome::Invalid => *error = Some("Hold Ctrl, Alt, or Super with a typing key."),
            RecordOutcome::Changed => *error = None,
            RecordOutcome::Ignored => return Some(Update::Ignored),
        }
        Some(Update::Changed)
    }

    pub(super) fn content(
        &self,
        picker: &Picker,
        rows: Vec<(String, Row)>,
        c: Chrome,
        cx: &mut Context<WorkspaceUi>,
    ) -> AnyElement {
        if let Self::Recording { error, .. } = self {
            return div()
                .flex()
                .flex_col()
                .when_some(*error, |column, error| {
                    column.child(div().px_2().py_1().child(error))
                })
                .child(
                    div()
                        .p_2()
                        .text_color(rgb(c.muted))
                        .child("Escape cancels. Backspace removes the last key."),
                )
                .into_any_element();
        }
        let mut list = choice_list(&picker.scroll);
        if rows.is_empty() {
            list = list.child(div().p_2().text_color(rgb(c.muted)).child("No matches"));
        }
        let id = picker.id;
        for (i, (title, row)) in rows.into_iter().enumerate() {
            // Every accepted row replaces or dismisses this sheet.
            let row = Cell::new(Some(row));
            list = list.child(
                choice_row(i, i == picker.chosen, c)
                    .child(div().child(title))
                    .on_click(cx.listener(move |ui, _, window, cx| {
                        if let Some(Picker {
                            kind: Sheet::Shortcuts(dialog),
                            ..
                        }) = ui.picker.as_mut().filter(|p| p.id == id)
                            && let Some(row) = row.take()
                        {
                            let update = dialog.choose(row);
                            ui.commit_shortcut(update, window, cx);
                        }
                    })),
            );
        }
        list.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{Edit, Row, ShortcutDialog, Target, Update};
    use gpui::{KeyDownEvent, Keystroke};
    use rex_api::workspace::keymap::{ActionDecl, KeyBinding};
    use serde_json::json;

    fn key(chord: &str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(chord).unwrap(),
            is_held: false,
        }
    }

    #[test]
    fn choosing_a_command_preserves_the_distinct_binding_arguments() {
        let mut action = ActionDecl::client("custom", "Custom");
        action.args = json!({"required":["id"]});
        let mut first = KeyBinding::new("custom", ["ctrl+k", "g"]);
        first.args = json!({"id":"alpha"});
        let mut second = KeyBinding::new("custom", ["ctrl+m"]);
        second.args = json!({"id":"beta"});
        let mut mode = first.clone();
        mode.mode = Some("copy".into());
        let bindings = [first.clone(), second, mode];
        let actions = [action.clone(), action];
        let mut dialog = ShortcutDialog::Actions;
        assert_eq!(dialog.rows("", actions.iter(), &bindings).len(), 2);
        let mut rows = dialog.rows("ALPHA", actions.iter(), &bindings);
        assert_eq!(rows.len(), 1);
        let Update::Show(mut dialog) = dialog.choose(rows.pop().unwrap().1) else {
            panic!("expected the binding list");
        };
        let mut rows = dialog.rows("", actions.iter(), &bindings);
        assert_eq!(rows.len(), 3);
        let Update::Save(target, Edit::Remove(keys)) = dialog.choose(rows.remove(1).1) else {
            panic!("expected a remove operation");
        };
        assert_eq!(target.action, "custom");
        assert_eq!(target.args, first.args);
        assert_eq!(keys, first.keys);
        let mut dialog = ShortcutDialog::Bindings(target);
        assert!(
            matches!(dialog.choose(rows.pop().unwrap().1), Update::Save(reset, Edit::Reset) if reset.args == first.args)
        );
    }

    #[test]
    fn explicit_empty_arguments_keep_their_own_binding() {
        let mut binding = KeyBinding::new("find", ["ctrl+f"]);
        binding.args = json!({});
        let actions = [ActionDecl::client("find", "Find")];
        let mut dialog = ShortcutDialog::Actions;
        let bindings = [KeyBinding::new("find", ["alt+f"]), binding];
        let mut rows = dialog.rows("", actions.iter(), &bindings);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].0, "Find {}");
        let Update::Show(dialog) = dialog.choose(rows.pop().unwrap().1) else {
            panic!("expected the binding list");
        };
        let rows = dialog.rows("remove", actions.iter(), &bindings);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, "Remove ctrl+f");
    }

    #[test]
    fn recording_keeps_validation_local_and_emits_one_edit_or_cancel() {
        let mut dialog = ShortcutDialog::Bindings(Target {
            action: "focus".into(),
            args: json!({"id":"alpha"}),
        });
        assert!(dialog.record(&key("enter"), false, true).is_none());
        let Update::Show(mut recording) = dialog.choose(Row::Record) else {
            panic!("expected recording");
        };
        for invalid in ["enter", "q"] {
            assert!(matches!(
                recording.record(&key(invalid), false, true),
                Some(Update::Changed)
            ));
            assert!(matches!(
                recording,
                ShortcutDialog::Recording { error: Some(_), .. }
            ));
        }
        for chord in ["ctrl-k", "f", "backspace", "g"] {
            assert!(matches!(
                recording.record(&key(chord), false, true),
                Some(Update::Changed)
            ));
        }
        let Some(Update::Save(saved, Edit::Bind(keys))) =
            recording.record(&key("enter"), false, true)
        else {
            panic!("expected a bind operation");
        };
        assert_eq!(saved.action, "focus");
        assert_eq!(saved.args, json!({"id":"alpha"}));
        assert_eq!(keys, ["ctrl+k", "g"]);
        let Update::Show(mut recording) = ShortcutDialog::Bindings(saved).choose(Row::Record)
        else {
            panic!("expected recording");
        };
        assert!(matches!(
            recording.record(&key("escape"), false, true),
            Some(Update::Cancel)
        ));
    }

    #[test]
    fn recording_consumes_held_keys_and_modifiers_without_redrawing() {
        let mut recording = ShortcutDialog::Recording {
            target: Target {
                action: "focus".into(),
                args: json!(null),
            },
            keys: vec![],
            error: None,
        };
        let mut held = key("ctrl-k");
        held.is_held = true;
        let mut modifier = key("k");
        modifier.keystroke.key = "shift".into();
        for event in [held, modifier] {
            assert!(matches!(
                recording.record(&event, false, true),
                Some(Update::Ignored)
            ));
        }
        assert!(
            matches!(recording, ShortcutDialog::Recording { keys, error: None, .. } if keys.is_empty())
        );
    }
}
