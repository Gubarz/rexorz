use super::custom_actions::{ActionControl, ChoiceGroup};
use super::plugins::{BarPreset, PluginEdit};
use super::*;
use crate::{
    config::preferences::MinimizedCorner,
    plugins::manifest::SettingKind,
    settings::options::{self, Kind, Spec},
    settings::text_field::TextField,
    workspace::workspace_ui::line_icon,
};
use anyhow::Context as _;
use gpui::{Bounds, KeyUpEvent, MouseButton, Pixels, rgba};
use rex_client::server_install::releases::Channel;
use serde_json::Value;
use std::sync::Arc;

const CORNERS: [(&str, MinimizedCorner); 4] = [
    ("Top left", MinimizedCorner::TopLeft),
    ("Top right", MinimizedCorner::TopRight),
    ("Bottom left", MinimizedCorner::BottomLeft),
    ("Bottom right", MinimizedCorner::BottomRight),
];

fn icon_preview(value: &str) -> Div {
    div().size(px(24.)).flex_none().when_some(
        crate::platform::desktop_presence::icon_preview(value),
        |slot, icon| {
            slot.child(
                gpui::img(icon)
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain),
            )
        },
    )
}
const CURSOR_STYLES: [(&str, CursorShape); 3] = [
    ("Block", CursorShape::Block),
    ("Bar", CursorShape::Bar),
    ("Underline", CursorShape::Underline),
];
const BLINK_SPEEDS: [(&str, BlinkSpeed); 5] = [
    ("Off", BlinkSpeed::Off),
    ("Slow", BlinkSpeed::Slow),
    ("Normal", BlinkSpeed::Normal),
    ("Fast", BlinkSpeed::Fast),
    ("Custom", BlinkSpeed::Custom),
];
const KEYBIND_PRESETS: [(&str, KeybindPreset); 3] = [
    ("Default", KeybindPreset::Default),
    ("tmux", KeybindPreset::Tmux),
    ("Zellij", KeybindPreset::Zellij),
];
const CHEVRON: &[&[(u8, u8)]] = &[&[(5, 2), (11, 8), (5, 14)]];
const CARET: &[&[(u8, u8)]] = &[&[(3, 6), (8, 11), (13, 6)]];

#[derive(Clone)]
pub(super) enum Edit {
    Option(&'static Spec),
    Padding(bool),
    MinimizedCorner,
    CursorStyle,
    BlinkSpeed,
    KeybindPreset,
    ServerReleaseChannel,
    Font,
    Theme(bool),
    BarsPreset,
    Plugin(PluginEdit),
    CustomAction(ChoiceGroup, Vec<custom_actions::Choice>),
}

impl Edit {
    pub(super) fn title(&self) -> &str {
        match self {
            Self::Option(spec) => spec.title,
            Self::Padding(false) => "Padding X",
            Self::Padding(true) => "Padding Y",
            Self::MinimizedCorner => "Minimized Floating Windows",
            Self::CursorStyle => "Cursor Style",
            Self::BlinkSpeed => "Blink Speed",
            Self::KeybindPreset => "Keybind Preset",
            Self::ServerReleaseChannel => "Release Channel",
            Self::Font => "Terminal Font",
            Self::Theme(_) => "Theme",
            Self::BarsPreset => "Toolbar & Status Bar Preset",
            Self::Plugin(plugin) => &plugin.spec.title,
            Self::CustomAction(group, _) => group.label(),
        }
    }

    pub(super) fn row_title(&self) -> &str {
        if matches!(self, Self::Font) {
            "Font"
        } else {
            self.title()
        }
    }

    pub(super) fn row_id(&self) -> SharedString {
        match self {
            Self::Plugin(plugin) => plugin.row_id(),
            _ => self.row_title().to_owned().into(),
        }
    }

    pub(super) fn dropdown(&self) -> bool {
        match self {
            Self::Option(spec) => {
                matches!(spec.kind, Kind::Choice(..))
                    || options::terminal::FONT_FACES.contains(&spec.id)
            }
            Self::Padding(_) | Self::Font => false,
            Self::Plugin(plugin) => matches!(plugin.spec.kind, SettingKind::Choice { .. }),
            _ => true,
        }
    }

    pub(super) fn summary(&self, prefs: &Preferences, cx: &App) -> String {
        match self {
            Self::Option(spec) => {
                let value = prefs.value(spec.id);
                match spec.kind {
                    Kind::Choice(..) => options::choice_label(value.as_str().unwrap_or_default()),
                    _ => options::display_value(&value),
                }
            }
            Self::Padding(vertical) => format!("{} pt", padding(prefs, *vertical)),
            Self::MinimizedCorner => choice_name(&CORNERS, prefs.minimized_corner),
            Self::CursorStyle => choice_name(&CURSOR_STYLES, prefs.cursor_shape),
            Self::BlinkSpeed => choice_name(&BLINK_SPEEDS, prefs.cursor_blink),
            Self::KeybindPreset => choice_name(&KEYBIND_PRESETS, prefs.keybind_preset),
            Self::ServerReleaseChannel => prefs.server_release_channel.label().into(),
            Self::Font => prefs
                .font_family
                .clone()
                .unwrap_or_else(|| "Default".into()),
            Self::Theme(dark) => theme::available()
                .into_iter()
                .find(|theme| {
                    theme.id
                        == prefs.theme(*dark).unwrap_or(if *dark {
                            "merino-dark"
                        } else {
                            "merino-light"
                        })
                })
                .map_or_else(String::new, |theme| theme.name.clone()),
            Self::BarsPreset => BarPreset::current(cx)
                .map_or("Custom", BarPreset::title)
                .into(),
            Self::Plugin(plugin) => plugin.value().as_str().unwrap_or_default().to_owned(),
            Self::CustomAction(_, choices) => choices
                .iter()
                .find(|(_, selected, _)| *selected)
                .map_or_else(String::new, |(label, _, _)| (*label).into()),
        }
    }
}

fn choice_name<T: Copy + PartialEq>(choices: &[(&str, T)], current: T) -> String {
    choices
        .iter()
        .find(|(_, value)| *value == current)
        .map_or_else(String::new, |(label, _)| (*label).into())
}

fn padding(prefs: &Preferences, vertical: bool) -> u16 {
    if vertical {
        prefs.padding_y
    } else {
        prefs.padding_x
    }
}

#[derive(PartialEq, Eq)]
enum Selection {
    Option(String),
    Corner(MinimizedCorner),
    Cursor(CursorShape),
    Blink(BlinkSpeed),
    Keybind(KeybindPreset),
    ServerReleaseChannel(Channel),
    Font(Option<String>),
    Theme(String),
    BarsPreset(BarPreset),
    CustomAction(usize),
}

pub(super) struct Choice {
    pub(super) label: String,
    value: Selection,
}

impl Choice {
    pub(super) fn description(&self) -> Option<&'static str> {
        Some(match self.value {
            Selection::Keybind(KeybindPreset::Default) => "Standard Super/Cmd shortcuts.",
            Selection::Keybind(KeybindPreset::Tmux) => {
                "Ctrl+B prefix sequences alongside Super shortcuts. Press Ctrl+B twice to send Ctrl+B."
            }
            Selection::Keybind(KeybindPreset::Zellij) => {
                "Zellij modes (Ctrl+P Pane, Ctrl+T Tab, Ctrl+N Resize, Ctrl+H Move, Ctrl+S Scroll, Ctrl+O Session, Ctrl+G Lock) and Alt quick-nav alongside Super shortcuts."
            }
            _ => return None,
        })
    }
}

pub(super) enum Draft {
    Choices {
        items: Arc<[Choice]>,
        selected: Option<usize>,
        default: Option<usize>,
    },
    Text {
        input: gpui::Entity<TextField>,
        hint: String,
        default: String,
    },
}

impl Draft {
    fn snapshot(&self, cx: &App) -> (Option<usize>, String) {
        match self {
            Self::Choices { selected, .. } => (*selected, String::new()),
            Self::Text { input, .. } => (None, input.read(cx).value().to_owned()),
        }
    }

    fn enum_choices<T: Copy + Default>(
        items: &[(&str, T)],
        current: T,
        selection: impl Fn(T) -> Selection,
    ) -> Self {
        Self::choices(
            items
                .iter()
                .map(|(label, value)| ((*label).into(), selection(*value))),
            Some(&selection(current)),
            &selection(T::default()),
        )
    }

    fn choices(
        entries: impl IntoIterator<Item = (String, Selection)>,
        current: Option<&Selection>,
        default: &Selection,
    ) -> Self {
        let items: Arc<[_]> = entries
            .into_iter()
            .map(|(label, value)| Choice { label, value })
            .collect();
        let selected =
            current.and_then(|current| items.iter().position(|item| item.value == *current));
        let default = items.iter().position(|item| item.value == *default);
        Self::Choices {
            items,
            selected,
            default,
        }
    }

    fn text(current: String, default: String, hint: String, cx: &mut Context<Settings>) -> Self {
        Self::Text {
            input: cx.new(|cx| TextField::text(current, cx)),
            hint,
            default,
        }
    }

    fn new(edit: &Edit, window: &Window, cx: &mut Context<Settings>) -> Self {
        let prefs = cx.global::<Preferences>();
        match edit {
            Edit::MinimizedCorner => {
                Self::enum_choices(&CORNERS, prefs.minimized_corner, Selection::Corner)
            }
            Edit::CursorStyle => {
                Self::enum_choices(&CURSOR_STYLES, prefs.cursor_shape, Selection::Cursor)
            }
            Edit::BlinkSpeed => {
                Self::enum_choices(&BLINK_SPEEDS, prefs.cursor_blink, Selection::Blink)
            }
            Edit::KeybindPreset => {
                Self::enum_choices(&KEYBIND_PRESETS, prefs.keybind_preset, Selection::Keybind)
            }
            Edit::ServerReleaseChannel => Self::enum_choices(
                &Channel::ALL.map(|channel| (channel.label(), channel)),
                prefs.server_release_channel,
                Selection::ServerReleaseChannel,
            ),
            Edit::Font => Self::choices(
                std::iter::once(("Default".into(), Selection::Font(None))).chain(
                    window
                        .text_system()
                        .installed_font_names()
                        .into_iter()
                        .map(|family| (family.clone(), Selection::Font(Some(family)))),
                ),
                Some(&Selection::Font(prefs.font_family.clone())),
                &Selection::Font(None),
            ),
            Edit::Theme(dark) => {
                let default = if *dark { "merino-dark" } else { "merino-light" };
                Self::choices(
                    theme::available()
                        .into_iter()
                        .filter(|theme| theme.dark == *dark)
                        .map(|theme| (theme.name.clone(), Selection::Theme(theme.id.clone()))),
                    Some(&Selection::Theme(
                        prefs.theme(*dark).unwrap_or(default).to_owned(),
                    )),
                    &Selection::Theme(default.to_owned()),
                )
            }
            Edit::BarsPreset => Self::choices(
                BarPreset::ALL
                    .into_iter()
                    .map(|preset| (preset.title().into(), Selection::BarsPreset(preset))),
                BarPreset::current(cx).map(Selection::BarsPreset).as_ref(),
                &Selection::BarsPreset(BarPreset::Default),
            ),
            Edit::Padding(vertical) => Self::text(
                padding(prefs, *vertical).to_string(),
                padding(&Preferences::default(), *vertical).to_string(),
                format!("Enter a whole number of points from 0 to {MAX_PADDING}."),
                cx,
            ),
            Edit::Plugin(plugin) => {
                let current = plugin.value().as_str().unwrap_or_default().to_owned();
                if let SettingKind::Choice { options, default } = &plugin.spec.kind {
                    Self::choices(
                        options
                            .iter()
                            .map(|value| (value.clone(), Selection::Option(value.clone()))),
                        Some(&Selection::Option(current)),
                        &Selection::Option(default.clone()),
                    )
                } else {
                    Self::text(
                        current,
                        plugin
                            .spec
                            .kind
                            .default_value()
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        plugin.spec.description.clone().unwrap_or_default(),
                        cx,
                    )
                }
            }
            Edit::CustomAction(group, choices) => Self::Choices {
                items: choices
                    .iter()
                    .enumerate()
                    .map(|(index, (label, _, _))| Choice {
                        label: (*label).into(),
                        value: Selection::CustomAction(index),
                    })
                    .collect(),
                selected: choices.iter().position(|(_, selected, _)| *selected),
                default: group.default_choice(),
            },
            Edit::Option(spec) => {
                let value = prefs.value(spec.id);
                let default = spec.default_value();
                let selection = |value: &Value| {
                    value
                        .as_str()
                        .map(|text| Selection::Option(text.to_owned()))
                };
                if options::terminal::FONT_FACES.contains(&spec.id) {
                    return Self::choices(
                        options::terminal::font_styles(prefs, spec.id)
                            .into_iter()
                            .map(|style| (style.clone(), Selection::Option(style))),
                        selection(&value).as_ref(),
                        &Selection::Option(default.as_str().unwrap_or_default().into()),
                    );
                }
                if let Kind::Choice(choices, default) = spec.kind {
                    return Self::choices(
                        choices
                            .iter()
                            .map(|s| (options::choice_label(s), Selection::Option((*s).into()))),
                        selection(&value).as_ref(),
                        &Selection::Option(default.into()),
                    );
                }
                let hint = match spec.kind {
                    Kind::Integer(min, max, _) => {
                        format!("Enter a whole number from {min} to {max}.")
                    }
                    Kind::Strings(_) => "Enter a JSON list of strings.".into(),
                    Kind::Color("") => "Enter #RRGGBB, or clear to use the theme color.".into(),
                    Kind::Color(_) => "Enter a color as #RRGGBB.".into(),
                    _ => String::new(),
                };
                Self::text(
                    options::display_value(&value),
                    options::display_value(&default),
                    hint,
                    cx,
                )
            }
        }
    }
}

pub(super) struct PreferenceDialog {
    pub(super) edit: Edit,
    pub(super) draft: Draft,
    focus: FocusHandle,
    okay: FocusHandle,
    pub(super) anchor: Option<Bounds<Pixels>>,
    options_scroll: ScrollHandle,
    fonts_scroll: Option<gpui::UniformListScrollHandle>,
    previous_focus: Option<FocusHandle>,
    accept_on_enter_release: bool,
    error: Option<String>,
}

enum SettingChange {
    Preference(Change),
    BarsPreset(BarPreset),
    Plugin(PluginEdit, String),
    CustomAction(ActionControl),
}

impl PreferenceDialog {
    fn enter_focus(&self, window: &Window, cx: &App) -> bool {
        match &self.draft {
            Draft::Choices { .. } => self.focus.is_focused(window),
            Draft::Text { input, .. } => {
                let input = input.read(cx);
                input.focus_handle().is_focused(window) && !input.is_composing()
            }
        }
    }

    fn change(&self, cx: &App) -> Result<Option<SettingChange>> {
        match &self.draft {
            Draft::Choices {
                items, selected, ..
            } => {
                let Some(item) = selected.and_then(|index| items.get(index)) else {
                    return Ok(None);
                };
                if let Selection::BarsPreset(preset) = item.value {
                    return Ok(Some(SettingChange::BarsPreset(preset)));
                }
                if let (Selection::Option(value), Edit::Plugin(plugin)) = (&item.value, &self.edit)
                {
                    return Ok(Some(SettingChange::Plugin(plugin.clone(), value.clone())));
                }
                if let (Selection::CustomAction(index), Edit::CustomAction(_, choices)) =
                    (&item.value, &self.edit)
                {
                    return Ok(Some(SettingChange::CustomAction(ActionControl::Choice(
                        choices[*index].2,
                    ))));
                }
                Ok(Some(SettingChange::Preference(
                    match (&item.value, &self.edit) {
                        (Selection::Option(value), Edit::Option(spec)) => {
                            Change::Option(spec.id, value.clone().into())
                        }
                        (Selection::Corner(value), _) => Change::MinimizedCorner(*value),
                        (Selection::Cursor(value), _) => Change::CursorShape(*value),
                        (Selection::Blink(value), _) => Change::CursorBlink(*value),
                        (Selection::Keybind(value), _) => Change::KeybindPreset(*value),
                        (Selection::ServerReleaseChannel(value), _) => {
                            Change::ServerReleaseChannel(*value)
                        }
                        (Selection::Font(value), _) => Change::FontFamily(value.clone()),
                        (Selection::Theme(name), Edit::Theme(dark)) => Change::Theme {
                            dark: *dark,
                            name: name.clone(),
                        },
                        _ => anyhow::bail!("Invalid setting choice"),
                    },
                )))
            }
            Draft::Text { input, .. } => {
                let text = input.read(cx).value();
                if let Edit::Plugin(plugin) = &self.edit {
                    return Ok(Some(SettingChange::Plugin(plugin.clone(), text.to_owned())));
                }
                Ok(Some(SettingChange::Preference(match &self.edit {
                    Edit::Option(spec) => Change::Option(spec.id, spec.parse(text)?),
                    Edit::Padding(vertical) => {
                        let points = text
                            .trim()
                            .parse::<u16>()
                            .ok()
                            .filter(|points| *points <= MAX_PADDING)
                            .with_context(|| {
                                format!("Enter a whole number of points from 0 to {MAX_PADDING}")
                            })?;
                        Change::Padding {
                            vertical: *vertical,
                            points,
                        }
                    }
                    _ => anyhow::bail!("Invalid setting value"),
                })))
            }
        }
    }

    pub(super) fn can_reset(&self) -> bool {
        match &self.draft {
            Draft::Choices {
                default, selected, ..
            } => default.is_some() && default != selected,
            Draft::Text { .. } => true,
        }
    }
}

impl Settings {
    pub(super) fn preference_row(
        &self,
        edit: Edit,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let row = div()
            .flex()
            .items_center()
            .w_full()
            .gap(px(12.))
            .child(div().flex_1().min_w_0().child(edit.row_title().to_owned()))
            .when(
                matches!(&edit, Edit::Option(spec) if spec.id == options::desktop::ICON_SELECTION),
                |row| row.child(icon_preview(prefs.text(options::desktop::ICON_SELECTION))),
            )
            .when(!matches!(edit, Edit::Theme(_)), |row| {
                row.child(
                    div()
                        .max_w(gpui::relative(0.4))
                        .truncate()
                        .text_color(rgb(c.muted))
                        .child(edit.summary(prefs, cx)),
                )
            })
            .when_some(
                match &edit {
                    Edit::Theme(dark) => theme::available().into_iter().find(|theme| {
                        theme.id
                            == prefs.theme(*dark).unwrap_or(if *dark {
                                "merino-dark"
                            } else {
                                "merino-light"
                            })
                    }),
                    _ => None,
                },
                |row, theme| {
                    row.child(
                        div()
                            .max_w(gpui::relative(0.8))
                            .child(Self::theme_preview(&theme, None, c)),
                    )
                },
            )
            .child(
                div()
                    .flex_none()
                    .text_color(rgb(c.muted))
                    .child(line_icon(if edit.dropdown() { CARET } else { CHEVRON })),
            );
        let id = edit.row_id();
        self.position_preference_row(
            id.clone(),
            Self::list_button_style(id, row, c)
                .tab_index(0)
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.open_preference(edit.clone(), window, cx)
                })),
            cx,
        )
    }

    pub(super) fn open_preference(
        &mut self,
        edit: Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Edit::Option(spec) = edit
            && (matches!(spec.kind, Kind::Bool(_))
                || !cx.global::<Preferences>().shows_option(spec))
        {
            return;
        }
        let previous_focus = self
            .dialog
            .take()
            .and_then(|dialog| dialog.previous_focus)
            .or_else(|| window.focused(cx));
        let draft = Draft::new(&edit, window, cx);
        let fonts_scroll = matches!(edit, Edit::Font).then(gpui::UniformListScrollHandle::new);
        if let Some(scroll) = &fonts_scroll
            && let Draft::Choices {
                selected: Some(index),
                ..
            } = &draft
        {
            scroll.scroll_to_item(*index, gpui::ScrollStrategy::Center);
        }
        let focus = cx.focus_handle();
        if let Draft::Text { input, .. } = &draft {
            input.read(cx).focus_handle().focus(window);
        } else {
            focus.focus(window);
        }
        if edit.dropdown() {
            self.reveal = Some(edit.row_id());
        }
        self.dialog = Some(PreferenceDialog {
            edit,
            draft,
            focus,
            previous_focus,
            okay: cx.focus_handle(),
            anchor: None,
            options_scroll: ScrollHandle::new(),
            fonts_scroll,
            accept_on_enter_release: false,
            error: None,
        });
        cx.notify();
    }

    pub(super) fn dismiss_preference(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.take() {
            dialog
                .previous_focus
                .as_ref()
                .unwrap_or(&self.focus)
                .focus(window);
            cx.notify();
        }
    }

    pub(super) fn select_preference(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.as_mut()
            && let Draft::Choices {
                selected, items, ..
            } = &mut dialog.draft
            && index < items.len()
        {
            *selected = Some(index);
            dialog.error = None;
            cx.notify();
        }
    }

    pub(super) fn reset_preference(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.as_mut() {
            match &mut dialog.draft {
                Draft::Choices {
                    selected, default, ..
                } => {
                    *selected = *default;
                    if let (Some(scroll), Some(index)) = (&dialog.fonts_scroll, *default) {
                        scroll.scroll_to_item(index, gpui::ScrollStrategy::Top);
                    }
                    dialog.focus.focus(window);
                }
                Draft::Text { input, default, .. } => {
                    input.update(cx, |input, cx| input.set_value(default.clone(), cx));
                }
            }
            dialog.error = None;
            cx.notify();
        }
    }

    pub(super) fn choose_preference(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_preference(index, cx);
        if self
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.edit.dropdown())
        {
            self.accept_preference(window, cx);
        }
    }

    pub(super) fn accept_preference(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        match dialog.change(cx) {
            Ok(Some(SettingChange::Preference(change))) => {
                let save = Self::persist_preference(change, cx);
                let focus = dialog.focus.clone();
                let submitted = dialog.draft.snapshot(cx);
                cx.spawn_in(window, async move |view, cx| {
                    let result = save.await;
                    let _ = view.update_in(cx, |settings, window, cx| {
                        let Some(dialog) = settings.dialog.as_mut() else {
                            return;
                        };
                        // A slow write may finish after another edit or a new dialog.
                        if dialog.focus != focus || dialog.draft.snapshot(cx) != submitted {
                            return;
                        }
                        match result {
                            Ok(()) => settings.dismiss_preference(window, cx),
                            Err(error) => {
                                dialog.error = Some(format!("Could not save setting. {error:#}"));
                                cx.notify();
                            }
                        }
                    });
                })
                .detach();
                return;
            }
            Ok(Some(SettingChange::BarsPreset(preset))) => self.apply_bar_preset(preset, cx),
            Ok(Some(SettingChange::Plugin(plugin, value))) => {
                self.set_plugin_value(plugin, value, cx)
            }
            Ok(Some(SettingChange::CustomAction(action))) => {
                self.custom_action_control(action, window, cx)
            }
            Ok(None) => {}
            Err(error) => {
                dialog.error = Some(format!("{error:#}"));
                cx.notify();
                return;
            }
        }
        self.dismiss_preference(window, cx);
    }

    pub(super) fn preference_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(dialog) = self.dialog.as_ref() else {
            return false;
        };
        match event.keystroke.key.as_str() {
            "escape" => self.dismiss_preference(window, cx),
            "up" | "down" | "home" | "end"
                if matches!(dialog.draft, Draft::Choices { .. })
                    && !event.keystroke.modifiers.modified() =>
            {
                if let Draft::Choices {
                    items, selected, ..
                } = &dialog.draft
                {
                    let last = items.len().saturating_sub(1);
                    let next = match event.keystroke.key.as_str() {
                        "up" => selected.map_or(last, |i| i.saturating_sub(1)),
                        "down" => selected.map_or(0, |i| (i + 1).min(last)),
                        "end" => last,
                        _ => 0,
                    };
                    if let Some(scroll) = &dialog.fonts_scroll {
                        scroll.scroll_to_item(next, gpui::ScrollStrategy::Top);
                    } else {
                        dialog.options_scroll.scroll_to_item(next);
                    }
                    self.select_preference(next, cx);
                }
            }
            "tab"
                if !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.platform
                    && !event.keystroke.modifiers.alt =>
            {
                if dialog.edit.dropdown() {
                    self.dismiss_preference(window, cx);
                    return false;
                } else if event.keystroke.modifiers.shift {
                    window.focus_prev();
                    if !dialog.focus.contains_focused(window, cx) {
                        dialog.okay.focus(window);
                    }
                } else {
                    window.focus_next();
                    if !dialog.focus.contains_focused(window, cx) {
                        dialog.focus.focus(window);
                        window.focus_next();
                    }
                }
            }
            _ => return false,
        }
        cx.stop_propagation();
        true
    }

    fn choice_content(label: &str, selected: bool, c: Colors) -> Div {
        div()
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().truncate().child(label.to_owned()))
            .child(
                div()
                    .size(px(16.))
                    .flex_none()
                    .text_color(rgb(c.accent))
                    .when(selected, |mark| {
                        mark.child(line_icon(&[&[(2, 8), (6, 12), (14, 4)]]))
                    }),
            )
    }

    fn editor_keys(
        panel: gpui::Stateful<Div>,
        dialog: &PreferenceDialog,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        panel
            .track_focus(&dialog.focus)
            .tab_index(0)
            .tab_stop(false)
            .tab_group()
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key != "enter" || event.is_held {
                    return;
                }
                let Some(dialog) = view.dialog.as_mut() else {
                    return;
                };
                dialog.accept_on_enter_release =
                    !event.keystroke.modifiers.modified() && dialog.enter_focus(window, cx);
                if dialog.accept_on_enter_release {
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(|view, event: &KeyUpEvent, window, cx| {
                if event.keystroke.key != "enter" {
                    return;
                }
                let Some(dialog) = view.dialog.as_mut() else {
                    return;
                };
                if std::mem::take(&mut dialog.accept_on_enter_release)
                    && !event.keystroke.modifiers.modified()
                    && dialog.enter_focus(window, cx)
                {
                    view.accept_preference(window, cx);
                    cx.stop_propagation();
                }
            }))
    }

    fn render_dropdown(
        &self,
        dialog: &PreferenceDialog,
        c: Colors,
        dark: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let bounds = dialog.anchor?;
        let Draft::Choices {
            items,
            selected,
            default,
        } = &dialog.draft
        else {
            return None;
        };
        let show_reset = default.is_some() && default != selected;
        let theme_menu = matches!(dialog.edit, Edit::Theme(_));
        let row_height = if theme_menu { 46. } else { 34. };
        let height =
            px(10. + (items.len() + usize::from(show_reset)) as f32 * row_height).min(px(310.));
        let viewport = window.viewport_size();
        let below = (viewport.height - bounds.bottom() - px(12.)).max(px(0.));
        let above = (bounds.top() - px(12.)).max(px(0.));
        let flipped = below < height && above > below;
        let available = if flipped { above } else { below };
        let right = bounds.right() - px(4.);
        let anchor = if flipped {
            gpui::Corner::BottomRight
        } else {
            gpui::Corner::TopRight
        };
        let y = if flipped {
            bounds.top() - px(4.)
        } else {
            bounds.bottom() + px(4.)
        };
        let mut list = div()
            .id("setting-dropdown-options")
            .flex()
            .flex_col()
            .min_h_0()
            .max_h(available.min(height).max(px(48.)))
            .overflow_y_scroll()
            .track_scroll(&dialog.options_scroll)
            .p(px(4.));
        for (index, item) in items.iter().enumerate() {
            let active = *selected == Some(index);
            let content = match &item.value {
                Selection::Theme(id) => theme::available()
                    .into_iter()
                    .find(|theme| theme.id == *id)
                    .map(|theme| Self::theme_preview(&theme, Some(active), c))
                    .unwrap_or_else(|| Self::choice_content(&item.label, active, c)),
                _ => Self::choice_content(&item.label, active, c),
            };
            let content = if let (Edit::Option(spec), Selection::Option(value)) =
                (&dialog.edit, &item.value)
                && spec.id == options::desktop::ICON_SELECTION
            {
                div()
                    .flex()
                    .items_center()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.))
                    .child(icon_preview(value))
                    .child(content)
            } else {
                content
            };
            list = list.child(
                Self::list_button_style(format!("dropdown-choice-{index}"), content, c)
                    .flex_shrink_0()
                    .min_h(px(row_height))
                    .px(px(8.))
                    .rounded(px(6.))
                    .when(active, |row| row.bg(rgb(c.selected)))
                    .when_some(item.description(), |row, hint| {
                        row.tooltip(move |window, cx| {
                            crate::workspace::workspace_ui::hint(hint, window, cx)
                        })
                    })
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.choose_preference(index, window, cx)
                    })),
            );
        }
        if let Some(default) = default.filter(|_| show_reset) {
            list = list
                .child(div().h(px(1.)).my(px(3.)).flex_shrink_0().bg(rgb(c.line)))
                .child(
                    Self::list_button_style("dropdown-default", "Restore Default", c)
                        .flex_shrink_0()
                        .min_h(px(34.))
                        .px(px(8.))
                        .rounded(px(6.))
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.choose_preference(default, window, cx)
                        })),
                );
        }
        let menu = Self::editor_keys(div().id("setting-dropdown"), dialog, cx)
            .w(if theme_menu {
                bounds.size.width.min(px(576.))
            } else {
                px(248.)
            })
            .min_w_0()
            .flex()
            .flex_col()
            .bg(rgb(c.field))
            .rounded(px(10.))
            .shadow_lg()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(list)
            .children(dialog.error.iter().map(|error| {
                div()
                    .px(px(8.))
                    .pb(px(7.))
                    .text_color(rgb(if dark { 0xffafa5 } else { 0x9e2b20 }))
                    .child(error.clone())
            }));
        Some(
            div()
                .id("settings-dropdown-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        view.dismiss_preference(window, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    gpui::anchored()
                        .anchor(anchor)
                        .position(gpui::point(right, y))
                        .snap_to_window_with_margin(gpui::Edges::all(px(8.)))
                        .child(menu),
                ),
        )
    }

    pub(super) fn render_preference(
        &self,
        c: Colors,
        dark: bool,
        corner_radius: gpui::Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let dialog = self.dialog.as_ref()?;
        if dialog.edit.dropdown() {
            return self.render_dropdown(dialog, c, dark, window, cx);
        }
        let body = match &dialog.draft {
            Draft::Choices {
                items, selected, ..
            } => {
                let scroll = dialog.fonts_scroll.clone()?;
                let items = items.clone();
                let count = items.len();
                let selected = *selected;
                div().child(
                    gpui::uniform_list(
                        "font-choices",
                        count,
                        cx.processor(move |_, indices: std::ops::Range<usize>, _, cx| {
                            indices
                                .map(|index| {
                                    let item = &items[index];
                                    let active = selected == Some(index);
                                    let mut row = Self::choice_content(&item.label, active, c);
                                    if let Selection::Font(Some(family)) = &item.value {
                                        row = row.child(
                                            div()
                                                .font_family(family.clone())
                                                .text_color(rgb(c.muted))
                                                .child("Aa 0123"),
                                        );
                                    }
                                    Self::list_button_style(format!("font-choice-{index}"), row, c)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.select_preference(index, cx);
                                        }))
                                        .w_full()
                                        .h(px(40.))
                                        .min_h_0()
                                        .rounded(px(7.))
                                        .when(active, |row| row.bg(rgb(c.selected)))
                                })
                                .collect()
                        }),
                    )
                    .w_full()
                    .track_scroll(scroll)
                    .h((window.viewport_size().height - px(182.)).clamp(px(120.), px(360.))),
                )
            }
            Draft::Text { input, hint, .. } => div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(input.clone())
                .when(!hint.is_empty(), |body| {
                    body.child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(c.muted))
                            .child(hint.clone()),
                    )
                }),
        };
        let okay_fg = if dark { c.background } else { 0xffffff };
        let okay = div()
            .id("preference-okay")
            .track_focus(&dialog.okay)
            .tab_index(0)
            .flex()
            .items_center()
            .justify_center()
            .min_h(px(34.))
            .min_w(px(74.))
            .rounded(px(7.))
            .border_2()
            .border_color(gpui::transparent_black())
            .bg(rgb(c.accent))
            .text_color(rgb(okay_fg))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .hover(move |s| {
                s.bg(rgb(crate::workspace::workspace_ui::blend(
                    c.accent, c.field, 0.10,
                )))
            })
            .focus(move |s| s.border_color(rgb(c.text)))
            .on_click(cx.listener(|view, _, window, cx| view.accept_preference(window, cx)))
            .child("OK");
        let max_height = (window.viewport_size().height - px(40.)).max(px(100.));
        Some(
            div()
                .id("preference-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .rounded(corner_radius)
                .bg(rgba(if dark { 0x0000009a } else { 0x171a244d }))
                .flex()
                .items_center()
                .justify_center()
                .p(px(20.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|view, _, window, cx| {
                        view.dismiss_preference(window, cx);
                        cx.stop_propagation();
                    }),
                )
                .child(
                    Self::editor_keys(div().id("preference-dialog"), dialog, cx)
                        .w_full()
                        .max_w(px(448.))
                        .max_h(max_height)
                        .flex()
                        .flex_col()
                        .bg(rgb(c.field))
                        .rounded(px(14.))
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .flex_none()
                                .px(px(18.))
                                .pt(px(16.))
                                .pb(px(8.))
                                .text_size(px(17.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(dialog.edit.title().to_owned()),
                        )
                        .child(
                            div()
                                .id("preference-options")
                                .min_h_0()
                                .overflow_y_scroll()
                                .px(px(12.))
                                .pt(px(4.))
                                .pb(px(12.))
                                .child(body)
                                .children(dialog.error.as_ref().map(|error| {
                                    div()
                                        .min_h(px(52.))
                                        .pt(px(8.))
                                        .text_size(px(13.))
                                        .text_color(rgb(if dark { 0xffafa5 } else { 0x9e2b20 }))
                                        .child(error.clone())
                                })),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .border_t_1()
                                .border_color(rgb(c.line))
                                .px(px(14.))
                                .py(px(12.))
                                .child(div().flex().items_center().flex_1().children(
                                    dialog.can_reset().then(|| {
                                        Self::list_button_style(
                                            "preference-reset",
                                            "Restore Default",
                                            c,
                                        )
                                        .tab_index(0)
                                        .min_h(px(32.))
                                        .rounded(px(7.))
                                        .bg(rgb(c.hover))
                                        .on_click(
                                            cx.listener(|view, _, window, cx| {
                                                view.reset_preference(window, cx)
                                            }),
                                        )
                                    }),
                                ))
                                .child(okay),
                        ),
                ),
        )
    }
}
