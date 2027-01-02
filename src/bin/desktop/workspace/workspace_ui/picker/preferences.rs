use super::{Change, Preferences, Sheet, filtered};
use rex_config::options::{self, Field, Kind, Spec, terminal::FONT_FACES};
use serde_json::Value;

impl Sheet {
    pub(super) fn option(spec: &'static Spec) -> Option<Self> {
        let title = match spec.field {
            None | Some(Field::FocusFollowsMouse) => spec.title,
            Some(Field::PaddingX) => "Horizontal Padding",
            Some(Field::PaddingY) => "Vertical Padding",
            Some(Field::ExtendedLight) => "Extended Light Theme Palette",
            Some(Field::ExtendedDark) => "Extended Dark Theme Palette",
            Some(_) => return None,
        };
        Some(Self::Option { spec, title })
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum OptionValue {
    Flag(bool),
    Text(String),
}

pub(super) fn option_has_choices(spec: &Spec) -> bool {
    matches!(spec.kind, Kind::Bool(_) | Kind::Choice(..)) || FONT_FACES.contains(&spec.id)
}

pub(super) fn option_choices(
    spec: &Spec,
    title: &str,
    prefs: &Preferences,
) -> Vec<(String, OptionValue)> {
    match spec.kind {
        Kind::Bool(_) if spec.field.is_some() => vec![
            (format!("Enable {title}"), OptionValue::Flag(true)),
            (format!("Disable {title}"), OptionValue::Flag(false)),
        ],
        Kind::Bool(_) => vec![
            ("On".into(), OptionValue::Flag(true)),
            ("Off".into(), OptionValue::Flag(false)),
        ],
        Kind::Choice(choices, _) => choices
            .iter()
            .map(|value| {
                (
                    options::choice_label(value),
                    OptionValue::Text((*value).into()),
                )
            })
            .collect(),
        _ if FONT_FACES.contains(&spec.id) => crate::config::fonts::font_styles(prefs, spec.id)
            .into_iter()
            .map(|style| (style.clone(), OptionValue::Text(style)))
            .collect(),
        _ => Vec::new(),
    }
}

pub(super) fn option_index(rows: &[(String, OptionValue)], current: &Value) -> usize {
    rows.iter()
        .position(|(_, value)| match value {
            OptionValue::Flag(flag) => current.as_bool() == Some(*flag),
            OptionValue::Text(text) => current.as_str() == Some(text.as_str()),
        })
        .unwrap_or_default()
}

pub(super) fn activity_rows(
    id: &'static str,
    prefs: &Preferences,
) -> Vec<(String, Option<&'static str>)> {
    let enabled = prefs.flag(id);
    let verb = if enabled { "Disable" } else { "Enable" };
    let mut rows = vec![(format!("{verb} Activity"), None)];
    rows.extend(options::activity::CHANNELS.iter().map(|&(key, label)| {
        let enabled = prefs.activity.activity_channel(id, key);
        (
            format!("{label} · {}", if enabled { "On" } else { "Off" }),
            Some(key),
        )
    }));
    rows
}

pub(super) fn activity_change(
    id: &'static str,
    channel: Option<&'static str>,
    prefs: &Preferences,
) -> Change {
    match channel {
        None => Change::Option(id, (!prefs.flag(id)).into()),
        Some(key) => Change::ActivityChannel(id, key, !prefs.activity.activity_channel(id, key)),
    }
}

pub(super) fn theme_rows(dark: bool) -> Vec<(String, String)> {
    crate::config::theme::import::available()
        .into_iter()
        .filter(|theme| theme.dark == dark)
        .map(|theme| (theme.name.clone(), theme.id.clone()))
        .collect()
}

pub(super) fn option_input(
    spec: &Spec,
    title: &str,
    prefs: &Preferences,
    query: &str,
    chosen: usize,
) -> anyhow::Result<Option<Value>> {
    if !option_has_choices(spec) {
        return spec.parse(query).map(Some);
    }
    Ok(filtered(query, option_choices(spec, title, prefs))
        .into_iter()
        .nth(chosen)
        .map(|(_, value)| match value {
            OptionValue::Flag(flag) => Value::Bool(flag),
            OptionValue::Text(text) => Value::String(text),
        }))
}

#[cfg(test)]
mod option_tests {
    use super::{
        Change, Field, OptionValue, Preferences, Sheet, Value, activity_change, activity_rows,
        filtered, option_choices, option_has_choices, option_index, option_input, options,
    };

    #[test]
    fn only_inline_fields_open_in_the_option_picker() {
        let prefs = Preferences::default();
        let mut titles = Vec::new();
        for spec in options::FIELDS {
            let Some(Sheet::Option { title, .. }) = Sheet::option(spec) else {
                continue;
            };
            titles.push(title);
            if matches!(spec.field, Some(Field::PaddingX | Field::PaddingY)) {
                assert!(!option_has_choices(spec));
                assert!(option_choices(spec, title, &prefs).is_empty());
            } else {
                assert!(option_has_choices(spec));
                let rows = option_choices(spec, title, &prefs);
                assert_eq!(rows.len(), 2);
                for (row, label, value) in
                    [(&rows[0], "Enable", true), (&rows[1], "Disable", false)]
                {
                    assert_eq!(row.0, format!("{label} {title}"));
                    assert_eq!(row.1, OptionValue::Flag(value));
                }
            }
        }
        assert_eq!(
            titles,
            [
                "Horizontal Padding",
                "Vertical Padding",
                "Extended Light Theme Palette",
                "Extended Dark Theme Palette",
                "Focus Follows Mouse"
            ]
        );
    }

    #[test]
    fn generic_options_keep_catalog_titles_and_boolean_labels() {
        for spec in options::generic() {
            assert!(
                matches!(Sheet::option(spec), Some(Sheet::Option {title, ..}) if title == spec.title)
            );
        }
        let spec = options::find_generic(options::terminal::LIGATURES).unwrap();
        let rows = option_choices(spec, spec.title, &Preferences::default());
        assert_eq!(rows[0].0, "On");
        assert_eq!(rows[1].0, "Off");
        assert_eq!(option_index(&rows, &Value::Bool(false)), 1);
        let spec = options::find_generic(options::appearance::PADDING_COLOR).unwrap();
        let rows = option_choices(spec, spec.title, &Preferences::default());
        assert_eq!(option_index(&rows, &Value::String("always".into())), 2);
        assert_eq!(option_index(&rows, &Value::String("missing".into())), 0);
        let prefs = Preferences::default();
        assert_eq!(
            option_input(spec, spec.title, &prefs, "alw", 0).unwrap(),
            Some("always".into())
        );
        assert_eq!(
            option_input(spec, spec.title, &prefs, "alw", 1).unwrap(),
            None
        );
    }

    #[test]
    fn activity_toggle_preserves_the_selected_channel() -> anyhow::Result<()> {
        let id = options::activity::DONE;
        let mut prefs = Preferences::default();
        prefs.activity.set_channel(id, "sound", false)?;
        let rows = activity_rows(id, &prefs);
        assert!(
            matches!(activity_change(id, rows[0].1, &prefs), Change::Option(key, Value::Bool(false)) if key == id)
        );
        let sound = filtered("SOUND", rows);
        assert_eq!(sound.len(), 1);
        assert!(
            matches!(activity_change(id, sound[0].1, &prefs), Change::ActivityChannel(key, "sound", true) if key == id)
        );
        Ok(())
    }
}
