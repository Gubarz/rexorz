use super::{Chrome, Picker, Sheet, WorkspaceUi, choice_list, choice_row};
use crate::config::layouts::LayoutCatalog;
use gpui::{Context, ParentElement, StatefulInteractiveElement, Styled, div, rgb};

#[derive(PartialEq)]
pub(in crate::workspace::workspace_ui) struct SessionLayouts {
    rows: Vec<LayoutRow>,
    error: Option<String>,
}

#[derive(PartialEq)]
pub(super) struct LayoutRow {
    title: String,
    pub(super) id: String,
}

impl SessionLayouts {
    pub(in crate::workspace::workspace_ui) fn load() -> Self {
        match LayoutCatalog::load() {
            Ok(catalog) => Self {
                rows: catalog
                    .templates
                    .into_iter()
                    .map(|template| LayoutRow {
                        title: template.name,
                        id: template.id,
                    })
                    .collect(),
                error: None,
            },
            Err(error) => Self {
                rows: Vec::new(),
                error: Some(format!("{error:#}")),
            },
        }
    }

    pub(super) fn rows(&self, query: &str) -> impl Iterator<Item = &LayoutRow> {
        let query = query.to_lowercase();
        self.rows
            .iter()
            .filter(move |row| query.is_empty() || row.title.to_lowercase().contains(&query))
    }

    pub(super) fn content(
        &self,
        picker: &Picker,
        c: Chrome,
        cx: &mut Context<WorkspaceUi>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut list = choice_list(&picker.scroll);
        let mut rows = self.rows(picker.field.text()).peekable();
        if let Some(error) = &self.error {
            return list.child(div().px_2().py_1().child(error.clone()));
        } else if rows.peek().is_none() {
            list = list.child(div().p_2().text_color(rgb(c.muted)).child("No matches"));
        }
        let id = picker.id;
        for (i, row) in rows.enumerate() {
            let layout = row.id.clone();
            list = list.child(
                choice_row(i, i == picker.chosen, c)
                    .child(div().child(row.title.clone()))
                    .on_click(cx.listener(move |ui, _, window, cx| {
                        if let Some(picker) = ui.picker.as_mut().filter(|p| p.id == id)
                            && let Sheet::SessionLayouts(current) = &picker.kind
                            && current
                                .rows(picker.field.text())
                                .nth(i)
                                .is_some_and(|r| r.id == layout)
                        {
                            picker.chosen = i;
                            ui.submit_sheet(window, cx);
                        }
                    })),
            );
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::{LayoutRow, SessionLayouts};

    #[test]
    fn filtered_layouts_preserve_catalog_order_and_distinguish_duplicate_names() {
        let dialog = SessionLayouts {
            rows: [("first", "Rust"), ("second", "Shell"), ("third", "Rust")]
                .into_iter()
                .map(|(id, name)| LayoutRow {
                    id: id.into(),
                    title: name.into(),
                })
                .collect(),
            error: None,
        };
        assert_eq!(dialog.rows("").count(), 3);
        assert_eq!(
            dialog
                .rows("RuST")
                .map(|row| row.id.as_str())
                .collect::<Vec<_>>(),
            ["first", "third"]
        );
        assert!(dialog.rows("first").next().is_none());
    }
}
