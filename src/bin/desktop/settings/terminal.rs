use super::{BlinkSpeed, Change, Colors, Edit, Field, Preferences, Settings, controls::Number};
use gpui::{Context, Div, InteractiveElement, ParentElement};

pub(super) enum Row {
    Editor(Edit),
    Stepper(Field, &'static str, &'static str),
    ForceCursor,
}

impl Row {
    pub(super) fn title(&'static self) -> &'static str {
        match self {
            Self::Editor(edit) => edit.row_title(),
            Self::Stepper(_, title, _) => title,
            Self::ForceCursor => "Force cursor style",
        }
    }
}

const SECTIONS: &[(&str, &[(Row, &str)])] = &[
    (
        "Typography",
        &[
            (Row::Editor(Edit::Font), "terminal typography typeface"),
            (
                Row::Stepper(Field::FontSize, "Font Size", "pt"),
                "terminal typography text size",
            ),
        ],
    ),
    (
        "Cursor",
        &[
            (Row::Editor(Edit::CursorStyle), "block bar underline"),
            (Row::ForceCursor, "terminal cursor"),
            (Row::Editor(Edit::BlinkSpeed), "cursor"),
            (
                Row::Stepper(Field::CursorInterval, "Blink Interval", "ms"),
                "cursor milliseconds",
            ),
        ],
    ),
];

pub(super) fn sections(
    prefs: &Preferences,
) -> impl Iterator<
    Item = (
        &'static str,
        impl Iterator<Item = &'static (Row, &'static str)> + '_,
    ),
> {
    SECTIONS.iter().map(move |(heading, rows)| {
        (
            *heading,
            rows.iter().filter(|(row, _)| {
                !matches!(row, Row::Stepper(Field::CursorInterval, ..))
                    || prefs.terminal.cursor_blink == BlinkSpeed::Custom
            }),
        )
    })
}

impl Settings {
    pub(super) fn terminal_controls(
        &self,
        prefs: &Preferences,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> impl Iterator<Item = Div> {
        sections(prefs).map(move |(heading, rows)| {
            let mut group = Self::list_group(c);
            for (row, _) in rows {
                let label = row.title();
                let control = match row {
                    Row::Editor(edit) => {
                        group = group.child(self.preference_row(edit.clone(), prefs, c, cx));
                        continue;
                    }
                    Row::ForceCursor => Self::toggle(
                        label,
                        prefs.terminal.force_cursor_shape,
                        c,
                        cx,
                        Change::ForceCursorShape,
                    ),
                    Row::Stepper(field, _, unit) => {
                        let Some(number) = Number::read(field.spec(), prefs) else {
                            continue;
                        };
                        let current = number.current;
                        let controls = Self::stepper_controls(
                            label,
                            format!("{} {unit}", current as f32),
                            [current > number.min, current < number.max],
                            c,
                            cx,
                            move |view, cx, increase| {
                                view.set_number(number, number.stepped(increase), cx);
                            },
                        );
                        Self::value_row(label, controls).id(label)
                    }
                };
                group = group.child(self.position_preference_row(label, control, cx));
            }
            Self::section(heading).child(group)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{BlinkSpeed, Change, Field, Number, Preferences, sections};
    use anyhow::{Context as _, Result};
    use gpui::WindowAppearance;
    use rex_config::options::{appearance::SIDEBAR_SIZE, find_generic};

    #[test]
    fn visible_rows_keep_their_search_labels_and_order() {
        let mut prefs = Preferences::default();
        let rows = |prefs: &Preferences| {
            sections(prefs)
                .flat_map(|(_, rows)| rows.map(|(row, aliases)| (row.title(), *aliases)))
                .collect::<Vec<_>>()
        };
        let mut expected = vec![
            ("Font", "terminal typography typeface"),
            ("Font Size", "terminal typography text size"),
            ("Cursor Style", "block bar underline"),
            ("Force cursor style", "terminal cursor"),
            ("Blink Speed", "cursor"),
        ];
        assert_eq!(rows(&prefs), expected);
        prefs.terminal.cursor_blink = BlinkSpeed::Custom;
        expected.push(("Blink Interval", "cursor milliseconds"));
        assert_eq!(rows(&prefs), expected);
    }

    #[test]
    fn steppers_apply_typed_changes_and_clamp_at_catalog_limits() -> Result<()> {
        let mut prefs = Preferences::default();
        prefs.terminal.font_size = 13.5;
        prefs.terminal.cursor_interval_ms = 30;
        let system = WindowAppearance::Light;
        let size = Number::read(Field::FontSize.spec(), &prefs).context("font size")?;
        assert_eq!((size.min, size.max, size.step), (6., 96., 1.));
        assert!(
            matches!(size.change(size.stepped(true), system)?, Change::FontSize(value) if value == 14.5)
        );
        assert!(matches!(size.change(100., system)?, Change::FontSize(value) if value == 96.));
        let interval =
            Number::read(Field::CursorInterval.spec(), &prefs).context("blink interval")?;
        assert_eq!(
            (interval.min, interval.max, interval.step),
            (1., 60_000., 50.)
        );
        assert!(matches!(
            interval.change(interval.stepped(false), system)?,
            Change::CursorInterval(1)
        ));
        assert!(matches!(
            interval.change(interval.stepped(true), system)?,
            Change::CursorInterval(80)
        ));

        let spec = find_generic(SIDEBAR_SIZE).context("sidebar size")?;
        let sidebar = Number::read(spec, &prefs).context("integer option")?;
        assert!(
            matches!(sidebar.change(13.7, system)?, Change::Option(SIDEBAR_SIZE, value) if value == 14)
        );
        Ok(())
    }
}
