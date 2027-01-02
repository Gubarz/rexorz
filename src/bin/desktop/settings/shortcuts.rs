use super::*;
use crate::{
    config::shortcuts::{self as bindings, KeymapSnapshot},
    platform::keyboard,
};
use rex_api::workspace::keymap::{KeymapLayer, shortcut_args};
use rex_keys::{KeyChord, recording::RecordOutcome, same_chord};
use serde_json::{Value, json};
use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone)]
pub(super) struct ShortcutAction {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) args: Value,
    copy: Option<bindings::CopyBinding>,
    keys: Vec<Vec<String>>,
    modified: bool,
}

impl ShortcutAction {
    fn new(id: &str, title: &str, args: Value) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            args,
            copy: None,
            keys: Vec::new(),
            modified: false,
        }
    }

    pub(super) fn category(&self) -> &'static str {
        if self.copy.is_some() {
            return "Copy Mode";
        }
        match self.id.as_str() {
            crate::config::custom_actions::ACTION => "Custom Actions",
            id if id.starts_with("session.layout.") || id == "session.new.with_layout" => "Layouts",
            id if id.starts_with("session.") => "Sessions",
            id if id.starts_with("client.tab.") => "Tabs",
            id if id.starts_with("client.host.") => "Hosts",
            id if id.starts_with("pane.focus") => "Navigation",
            id if id.starts_with("pane.copy")
                || id.starts_with("pane.send")
                || id.starts_with("client.prompt.") =>
            {
                "Terminal"
            }
            id if id.starts_with("pane.") => "Panes",
            id if id.starts_with("client.") || id.starts_with("rexorz.") => "View",
            _ => "Custom & Lua",
        }
    }

    pub(super) fn keywords(&self) -> String {
        let chords = self
            .keys
            .iter()
            .map(|keys| format!("{} {}", key_label(keys), keys.join(", ")))
            .collect::<Vec<_>>()
            .join(" ");
        format!("{} {} {chords}", self.id, self.category())
    }

    pub(super) fn primary_keys(&self) -> Option<Vec<String>> {
        self.keys.first().cloned()
    }

    pub(super) fn primary_key_label(&self) -> String {
        self.keys
            .first()
            .map(|keys| key_label(keys))
            .unwrap_or_else(|| "Record Shortcut".into())
    }

    pub(super) fn subtitle(&self) -> String {
        if self.args.is_null() {
            return self.id.clone();
        }
        self.args.as_object().map_or_else(
            || self.args.to_string(),
            |fields| {
                fields
                    .iter()
                    .map(|(key, value)| {
                        format!(
                            "{key} {}",
                            value
                                .as_str()
                                .map_or_else(|| value.to_string(), str::to_owned)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(" · ")
            },
        )
    }
}

fn key_label(keys: &[String]) -> String {
    keys.iter()
        .map(|key| KeyChord::parse(key).to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

fn override_layer(cx: &App) -> Option<&KeymapLayer> {
    cx.try_global::<bindings::Changed>()?.0.first()
}

pub(super) fn actions(owner: gpui::EntityId, prefs: &Preferences, cx: &App) -> Vec<ShortcutAction> {
    let keymap = KeymapSnapshot::current(owner, prefs.client.keybind_preset, cx);
    let declarations = bindings::action_declarations(&keymap);
    let mut rows = BTreeMap::new();
    for (id, action) in &declarations {
        if !crate::workspace::workspace_ui::settings_actions::automation_action(id)
            && *id != crate::config::custom_actions::ACTION
            && (!id.starts_with("pane.copy_mode.") || *id == "pane.copy_mode.enter")
            && !action.requires_args()
        {
            let title = action.title.as_deref().unwrap_or(id);
            rows.insert(
                ((*id).to_owned(), "null".into()),
                ShortcutAction::new(id, title, Value::Null),
            );
        }
    }
    for spec in &cx
        .global::<crate::config::custom_actions::Catalog>()
        .actions
    {
        let args = json!({"id":spec.id});
        let action = crate::config::custom_actions::ACTION;
        rows.insert(
            (action.into(), args.to_string()),
            ShortcutAction::new(action, &spec.title, args),
        );
    }
    let mut add_binding = |id: &str, args: &Value, keys: &[String], modified: bool| {
        let args = shortcut_args(args);
        let row = rows
            .entry((id.into(), args.to_string()))
            .or_insert_with(|| {
                let title = declarations
                    .get(id)
                    .and_then(|action| action.title.as_deref())
                    .unwrap_or(id);
                ShortcutAction::new(id, title, args.clone())
            });
        row.modified |= modified;
        if !keys.is_empty() && !row.keys.iter().any(|old| same_chord(old, keys)) {
            row.keys.push(keys.to_vec());
        }
    };
    for binding in &keymap.bindings {
        if binding.mode.is_none() {
            add_binding(
                &binding.action,
                &binding.args,
                &binding.keys,
                binding.source.as_deref() == Some("recorded-shortcuts"),
            );
        }
    }
    if let Some(layer) = override_layer(cx) {
        for removal in &layer.removals {
            if removal.mode.is_none()
                && let Some(action) = &removal.action
            {
                add_binding(action, &removal.args, &[], true);
            }
        }
    }
    let mut rows: Vec<_> = rows.into_values().collect();
    rows.extend(bindings::copy_rows(&keymap, cx).into_iter().map(|binding| {
        let original = binding.original;
        let title = declarations
            .get(original.action.as_str())
            .and_then(|action| action.title.as_deref())
            .unwrap_or(&original.action);
        let title = format!("{title} · {}", key_label(&original.keys));
        let mut row = ShortcutAction::new(&original.action, &title, original.args.clone());
        row.copy = Some(original);
        row.modified = binding.modified;
        if !binding.keys.is_empty() {
            row.keys.push(binding.keys);
        }
        row
    }));
    rows
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Filter {
    #[default]
    All,
    Modified,
    Unbound,
}

impl Filter {
    pub(super) const VALUES: [(Self, &'static str); 3] = [
        (Self::All, "All"),
        (Self::Modified, "Modified"),
        (Self::Unbound, "Unbound"),
    ];
}

#[derive(Default)]
pub(super) struct ShortcutsPage {
    pub(super) query: String,
    pub(super) input: Option<gpui::Entity<OptionField>>,
    pub(super) filter: Filter,
    pub(super) record: Option<Record>,
}

pub(super) struct Record {
    action: ShortcutAction,
    previous: Option<Vec<String>>,
    keys: Vec<String>,
    pub(super) error: Option<String>,
    capture: Option<FocusHandle>,
}

impl Record {
    pub(super) fn title(&self) -> String {
        format!("Record Shortcut for {}", self.action.title)
    }

    pub(super) fn can_remove_key(&self) -> bool {
        self.capture.is_some() && !self.keys.is_empty()
    }

    pub(super) fn warning(
        &self,
        owner: gpui::EntityId,
        prefs: &Preferences,
        cx: &App,
    ) -> Option<String> {
        let keymap = KeymapSnapshot::current(owner, prefs.client.keybind_preset, cx);
        if let Some(original) = &self.action.copy {
            let conflict = bindings::copy_conflicts(original, &self.keys, &keymap, cx)
                .into_iter()
                .next()?;
            let title = crate::workspace::workspace_keys::action_title(&conflict.action)
                .unwrap_or(&conflict.action);
            return Some(format!(
                "Already bound to {title} ({}) in Copy Mode — saving will reassign it.",
                key_label(&conflict.keys)
            ));
        }
        let other =
            bindings::conflicts(&keymap, &self.keys, &self.action.id, &self.action.args).next()?;
        let id = other.action.as_str();
        let title = (id == crate::config::custom_actions::ACTION)
            .then(|| other.args["id"].as_str())
            .flatten()
            .and_then(|id| {
                cx.global::<crate::config::custom_actions::Catalog>()
                    .actions
                    .iter()
                    .find(|spec| spec.id == id)
                    .map(|spec| spec.title.as_str())
            })
            .or_else(|| {
                keymap
                    .actions
                    .iter()
                    .find(|action| action.name == id)
                    .and_then(|action| action.title.as_deref())
                    .filter(|title| !title.is_empty())
            })
            .or_else(|| crate::workspace::workspace_keys::action_title(id))
            .unwrap_or(id);
        Some(format!(
            "Already bound to {title} — saving will reassign it."
        ))
    }
}

impl Settings {
    pub(super) fn shortcut_rows(&self, prefs: &Preferences, cx: &App) -> Vec<ShortcutAction> {
        let query = self.shortcuts.query.trim().to_lowercase();
        let mut rows = actions(self.server.target.source, prefs, cx);
        rows.retain(|row| {
            if (self.shortcuts.filter == Filter::Modified && !row.modified)
                || (self.shortcuts.filter == Filter::Unbound && !row.keys.is_empty())
            {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let text =
                format!("{} {} {}", row.title, row.subtitle(), row.keywords()).to_lowercase();
            query.split_whitespace().all(|part| text.contains(part))
        });
        rows.sort_by(|a, b| (&a.title, &a.id).cmp(&(&b.title, &b.id)));
        rows
    }

    fn shortcut_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Entity<OptionField> {
        self.shortcuts
            .input
            .get_or_insert_with(|| {
                let view = cx.weak_entity();
                let query = self.shortcuts.query.clone();
                cx.new(|cx| {
                    let mut input = OptionField::text(query.clone(), cx);
                    input.configure(
                        query,
                        "Search shortcuts".into(),
                        Some(Rc::new(move |text, _, cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.shortcuts.query = text.into();
                                cx.notify();
                            });
                        })),
                        None,
                        window,
                        cx,
                    );
                    input
                })
            })
            .clone()
    }

    pub(super) fn shortlist(
        &mut self,
        prefs: &Preferences,
        c: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let search = self.shortcut_search(window, cx);
        let rows = Rc::new(self.shortcut_rows(prefs, cx));
        let mut filters = div().flex().items_center().flex_wrap().gap(px(6.));
        for (filter, title) in Filter::VALUES {
            filters = filters.child(Self::button(
                format!("shortcut-filter-{title}"),
                title,
                self.shortcuts.filter == filter,
                c,
                cx,
                move |view, cx| {
                    view.shortcuts.filter = filter;
                    cx.notify();
                },
            ));
        }
        filters = filters
            .child(Self::button(
                "shortcuts-copy-lua",
                "Copy Shortcuts as Lua",
                false,
                c,
                cx,
                Self::copy_shortcuts_as_lua,
            ))
            .child(Self::button(
                "shortcuts-copy-path",
                "Copy Config Path",
                false,
                c,
                cx,
                Self::copy_shortcut_config_path,
            ));
        if has_overrides(cx) {
            filters = filters.child(Self::button(
                "shortcuts-reset-all",
                "Reset All",
                false,
                c,
                cx,
                |view, cx| {
                    view.write_shortcut("", &Value::Null, bindings::Edit::ResetAll, cx);
                },
            ));
        }
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(Self::list_group(c).child(self.preference_row(
                Edit::KeybindPreset,
                prefs,
                c,
                cx,
            )))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(search)
                    .child(filters)
                    .children(self.error.clone()),
            );
        if rows.is_empty() {
            page = page.child(
                div()
                    .text_color(rgb(c.muted))
                    .child("No matching shortcuts"),
            );
        }
        let mut groups = BTreeMap::<_, Vec<_>>::new();
        for (index, row) in rows.iter().enumerate() {
            groups.entry(row.category()).or_default().push(index);
        }
        for category in [
            "Panes",
            "Tabs",
            "Sessions",
            "Terminal",
            "Copy Mode",
            "Navigation",
            "View",
            "Hosts",
            "Layouts",
            "Custom Actions",
            "Custom & Lua",
        ] {
            if let Some(indices) = groups.get(category) {
                let mut group = Self::list_group(c);
                for &index in indices {
                    group = group.child(self.shortcut_row(&rows, index, c, cx));
                }
                page = page.child(Self::section(category).child(group));
            }
        }
        page
    }

    fn copy_shortcuts_as_lua(&mut self, cx: &mut Context<Self>) {
        self.error = bindings::copy_as_lua(cx)
            .err()
            .map(|error| format!("{error:#}"));
        cx.notify();
    }

    fn copy_shortcut_config_path(&mut self, cx: &mut Context<Self>) {
        let keymap = KeymapSnapshot::current(
            self.server.target.source,
            cx.global::<Preferences>().client.keybind_preset,
            cx,
        );
        self.error = match keymap
            .config
            .as_ref()
            .and_then(|config| config.path.as_deref())
            .filter(|path| !path.is_empty())
        {
            Some(path) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.to_owned()));
                None
            }
            None => Some("The config path is unavailable.".into()),
        };
        cx.notify();
    }

    fn shortcut_row(
        &self,
        rows: &Rc<Vec<ShortcutAction>>,
        index: usize,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Div {
        let row = &rows[index];
        let label = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .child(row.title.clone())
            .child(
                div()
                    .text_size(px(12.))
                    .truncate()
                    .text_color(rgb(c.muted))
                    .child(row.subtitle()),
            );
        let mut controls = div()
            .max_w_full()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(px(4.));
        for (binding_index, keys) in row.keys.iter().enumerate() {
            let targets = rows.clone();
            let keycap = div()
                .id(SharedString::from(format!(
                    "shortcut-{index}-{binding_index}"
                )))
                .tab_index(0)
                .px(px(7.))
                .py(px(3.))
                .rounded(px(5.))
                .bg(rgb(c.hover))
                .cursor_pointer()
                .hover(move |button| button.bg(rgb(c.selected)))
                .on_click(cx.listener(move |view, _, window, cx| {
                    let row = &targets[index];
                    view.start_recording(
                        row.clone(),
                        Some(row.keys[binding_index].clone()),
                        window,
                        cx,
                    )
                }))
                .child(key_label(keys));
            let targets = rows.clone();
            let remove = Self::button(
                format!("unbind-{index}-{binding_index}"),
                "×",
                false,
                c,
                cx,
                move |view, cx| {
                    let row = &targets[index];
                    view.change_shortcut(
                        row,
                        bindings::BindingChange::Remove(row.keys[binding_index].clone()),
                        cx,
                    );
                },
            )
            .min_h_0()
            .px(px(5.));
            controls = controls.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .child(keycap)
                    .child(remove),
            );
        }
        if row.keys.is_empty() {
            let targets = rows.clone();
            controls = controls.child(
                div()
                    .id(("assign-shortcut", index))
                    .tab_index(0)
                    .cursor_pointer()
                    .rounded(px(6.))
                    .px(px(8.))
                    .py(px(4.))
                    .text_color(rgb(c.accent))
                    .hover(move |button| button.bg(rgb(c.hover)))
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.start_recording(targets[index].clone(), None, window, cx)
                    }))
                    .child("Assign"),
            );
        }
        if row.modified {
            let targets = rows.clone();
            controls = controls.child(
                Self::button(
                    format!("reset-shortcut-{index}"),
                    "Reset",
                    false,
                    c,
                    cx,
                    move |view, cx| {
                        view.change_shortcut(&targets[index], bindings::BindingChange::Reset, cx);
                    },
                )
                .min_h_0()
                .px(px(6.)),
            );
        }
        div()
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(12.))
            .py(px(8.))
            .min_h(px(47.))
            .child(label)
            .when(row.modified, |line| {
                line.child(
                    div()
                        .text_color(rgb(c.muted))
                        .text_size(px(11.))
                        .child("Modified"),
                )
            })
            .child(controls)
    }

    pub(super) fn start_recording(
        &mut self,
        action: ShortcutAction,
        previous: Option<Vec<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_preference(window, cx);
        let capture = action.copy.is_some().then(|| cx.focus_handle());
        capture.as_ref().unwrap_or(&self.focus).focus(window);
        self.shortcuts.record = Some(Record {
            action,
            previous,
            keys: Vec::new(),
            error: None,
            capture,
        });
        cx.notify();
    }

    pub(super) fn dismiss_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shortcuts.record = None;
        self.focus.focus(window);
        cx.notify();
    }

    fn remove_recorded_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(record) = &mut self.shortcuts.record
            && let Some(capture) = &record.capture
        {
            record.keys.pop();
            record.error = None;
            capture.focus(window);
            cx.notify();
        }
    }

    pub(super) fn handle_recording(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(record) = &mut self.shortcuts.record else {
            return false;
        };
        let stroke = &event.keystroke;
        if stroke.key == "tab"
            && !stroke.modifiers.platform
            && !stroke.modifiers.control
            && !stroke.modifiers.alt
        {
            return false;
        }
        let outcome = keyboard::event(
            stroke,
            window.modifiers().shift,
            cx.keyboard_layout().name() == "English (US)",
        )
        .record(
            &mut record.keys,
            event.is_held,
            record.action.copy.is_some(),
        );
        match outcome {
            RecordOutcome::Cancel => self.dismiss_recording(window, cx),
            RecordOutcome::Save => self.save_recording(window, cx),
            RecordOutcome::Changed | RecordOutcome::Invalid => {
                record.error = matches!(outcome, RecordOutcome::Invalid)
                    .then(|| "Hold Ctrl, Alt, or Super with a typing key.".into());
                cx.notify();
            }
            RecordOutcome::Ignored => {}
        }
        cx.stop_propagation();
        true
    }

    pub(super) fn save_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(record) = &self.shortcuts.record else {
            return;
        };
        let change = bindings::BindingChange::Assign {
            keys: record.keys.clone(),
            previous: record.previous.clone(),
        };
        let action = record.action.clone();
        if self.change_shortcut(&action, change, cx) {
            self.dismiss_recording(window, cx);
        }
    }

    fn change_shortcut(
        &mut self,
        action: &ShortcutAction,
        change: bindings::BindingChange,
        cx: &mut Context<Self>,
    ) -> bool {
        let keymap = KeymapSnapshot::current(
            self.server.target.source,
            cx.global::<Preferences>().client.keybind_preset,
            cx,
        );
        match bindings::prepare_edit(
            &action.id,
            &action.args,
            action.copy.clone(),
            change,
            &keymap,
            cx,
        ) {
            Ok(edit) => {
                self.write_shortcut(&action.id, &action.args, edit, cx);
                true
            }
            Err(error) => {
                if let Some(record) = &mut self.shortcuts.record {
                    record.error = Some(format!("{error:#}"));
                } else {
                    self.error = Some(format!("{error:#}"));
                }
                cx.notify();
                false
            }
        }
    }

    pub(super) fn write_shortcut(
        &mut self,
        action: &str,
        args: &Value,
        edit: bindings::Edit,
        cx: &mut Context<Self>,
    ) {
        let save = bindings::save_background(action.to_owned(), args.clone(), edit, cx);
        cx.spawn(async move |view, cx| {
            let result = save.await;
            let _ = view.update(cx, |view, cx| {
                view.error = result.err().map(|error| format!("{error:#}"));
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_shortcut_record(
        &self,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let record = self.shortcuts.record.as_ref()?;
        Some(
            modal_backdrop("shortcut-record-backdrop", Self::dismiss_recording, cx).child(
                modal_panel("shortcut-record", c)
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(17.))
                            .child(record.title()),
                    )
                    .child(
                        div()
                            .when_some(record.capture.as_ref(), |entry, focus| {
                                entry.track_focus(focus).tab_index(0)
                            })
                            .child(if record.keys.is_empty() {
                                div()
                                    .text_color(rgb(c.muted))
                                    .child(if record.capture.is_some() {
                                        "Press keys, then choose Save."
                                    } else {
                                        "Press keys. Enter saves, Backspace removes a chord."
                                    })
                            } else {
                                div().flex().flex_wrap().gap(px(5.)).children(
                                    record.keys.iter().map(|key| {
                                        div()
                                            .px(px(8.))
                                            .py(px(3.))
                                            .rounded(px(5.))
                                            .bg(rgb(c.hover))
                                            .child(KeyChord::parse(key).to_string())
                                    }),
                                )
                            }),
                    )
                    .children(
                        record
                            .warning(self.server.target.source, prefs, cx)
                            .map(|warning| {
                                div()
                                    .p(px(8.))
                                    .rounded(px(6.))
                                    .bg(rgb(c.selected))
                                    .child(warning)
                            }),
                    )
                    .children(
                        record
                            .error
                            .as_ref()
                            .map(|error| div().text_color(rgb(c.muted)).child(error.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .when(record.can_remove_key(), |actions| {
                                actions.child(Self::record_button(
                                    "shortcut-record-remove",
                                    "Remove Last Key",
                                    c,
                                    Self::remove_recorded_key,
                                    cx,
                                ))
                            })
                            .child(Self::record_button(
                                "shortcut-record-cancel",
                                "Cancel",
                                c,
                                Self::dismiss_recording,
                                cx,
                            ))
                            .child(
                                Self::record_button(
                                    "shortcut-record-save",
                                    "Save",
                                    c,
                                    Self::save_recording,
                                    cx,
                                )
                                .bg(rgb(c.selected)),
                            ),
                    ),
            ),
        )
    }

    fn record_button(
        id: &'static str,
        label: &'static str,
        c: Colors,
        activate: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        Self::list_button_style(id, label, c)
            .tab_index(0)
            .min_h(px(32.))
            .on_click(cx.listener(move |view, _, window, cx| activate(view, window, cx)))
            .on_key_down(cx.listener(move |view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers == gpui::Modifiers::default()
                    && matches!(event.keystroke.key.as_str(), "enter" | "return" | "space")
                {
                    activate(view, window, cx);
                    cx.stop_propagation();
                }
            }))
    }
}

pub(super) fn has_overrides(cx: &App) -> bool {
    override_layer(cx).is_some_and(|layer| !layer.bindings.is_empty() || !layer.removals.is_empty())
}

impl ShortcutAction {
    pub(super) fn accessible_actions(&self) -> Vec<(String, ShortcutControl)> {
        let mut nodes = Vec::new();
        for keys in &self.keys {
            let label = key_label(keys);
            nodes.push((
                format!("Rebind {} ({label})", self.title),
                ShortcutControl::Record(self.clone(), Some(keys.clone())),
            ));
            nodes.push((
                format!("Unbind {} ({label})", self.title),
                ShortcutControl::Unbind(self.clone(), keys.clone()),
            ));
        }
        if self.keys.is_empty() {
            nodes.push((
                format!("Assign {}", self.title),
                ShortcutControl::Record(self.clone(), None),
            ));
        }
        if self.modified {
            nodes.push((
                format!("Reset {}", self.title),
                ShortcutControl::Reset(self.clone()),
            ));
        }
        nodes
    }
}

pub(super) enum ShortcutControl {
    Search,
    Filter(Filter),
    CopyAsLua,
    CopyConfigPath,
    Record(ShortcutAction, Option<Vec<String>>),
    Unbind(ShortcutAction, Vec<String>),
    Reset(ShortcutAction),
    ResetAll,
    RemoveLast,
    Save,
    Cancel,
}

impl Settings {
    pub(super) fn use_shortcut_control(
        &mut self,
        control: ShortcutControl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match control {
            ShortcutControl::Search => self
                .shortcut_search(window, cx)
                .read(cx)
                .focus_handle()
                .focus(window),
            ShortcutControl::Filter(filter) => self.shortcuts.filter = filter,
            ShortcutControl::CopyAsLua => self.copy_shortcuts_as_lua(cx),
            ShortcutControl::CopyConfigPath => self.copy_shortcut_config_path(cx),
            ShortcutControl::Record(action, previous) => {
                self.start_recording(action, previous, window, cx)
            }
            ShortcutControl::Unbind(action, keys) => {
                self.change_shortcut(&action, bindings::BindingChange::Remove(keys), cx);
            }
            ShortcutControl::Reset(action) => {
                self.change_shortcut(&action, bindings::BindingChange::Reset, cx);
            }
            ShortcutControl::ResetAll => {
                self.write_shortcut("", &Value::Null, bindings::Edit::ResetAll, cx)
            }
            ShortcutControl::Save => self.save_recording(window, cx),
            ShortcutControl::RemoveLast => self.remove_recorded_key(window, cx),
            ShortcutControl::Cancel => self.dismiss_recording(window, cx),
        }
    }
}
