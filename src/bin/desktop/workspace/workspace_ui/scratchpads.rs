use super::{Caller, WorkspaceAction, WorkspaceUi};
use gpui::Context;
use rex_api::workspace::{ScratchpadKind, ScratchpadRequest, valid_scratchpad_name};

fn named_rows<'a>(
    items: impl Iterator<Item = (&'a str, bool)>,
    query: &str,
) -> Vec<(String, ScratchpadKind)> {
    let query = query.trim();
    let mut entries: Vec<_> = items.collect();
    entries.sort_by_key(|(name, _)| *name);
    let create = valid_scratchpad_name(query) && !entries.iter().any(|(name, _)| *name == query);
    let mut rows: Vec<_> = entries
        .into_iter()
        .map(|(name, active)| {
            let verb = if active { "Hide" } else { "Show" };
            (
                format!("{verb} {name}"),
                ScratchpadKind::Named {
                    name: name.to_owned(),
                    create_only: false,
                },
            )
        })
        .collect();
    if create {
        rows.push((
            format!("Create {query}"),
            ScratchpadKind::Named {
                name: query.to_owned(),
                create_only: true,
            },
        ));
    }
    rows
}

impl WorkspaceUi {
    pub(super) fn scratchpad_rows(&self, query: &str) -> Vec<(String, ScratchpadKind)> {
        let Some(view) = self
            .connection
            .session
            .state
            .as_ref()
            .and_then(|s| s.view.as_ref())
        else {
            return Vec::new();
        };
        named_rows(
            view.scratchpads()
                .map(|pad| (pad.name, pad.is_active(view))),
            query,
        )
    }

    pub(super) fn scratchpad_action(
        &mut self,
        kind: ScratchpadKind,
        caller: &mut Caller<'_>,
        cx: &mut Context<Self>,
    ) {
        let (Some(view), Some(tab)) = (
            self.connection
                .session
                .state
                .as_ref()
                .and_then(|state| state.view.as_ref()),
            self.tab(),
        ) else {
            return;
        };
        let show_in = match &kind {
            ScratchpadKind::QuickTerminal => None,
            ScratchpadKind::Named { name, .. } => view
                .scratchpads()
                .find(|pad| pad.name == name.trim() && !pad.is_active(view))
                .and_then(|pad| {
                    self.connection
                        .pane_registry
                        .detached
                        .get(&pad.window.window_id)
                        .copied()
                }),
        };
        self.send_with_hosts(
            WorkspaceAction::ToggleScratchpad(ScratchpadRequest {
                session: view.session_id.clone(),
                window: tab.window_id.clone(),
                kind,
            }),
            Vec::new(),
            caller.take_receipt(),
            cx,
        );
        if let Some(handle) = show_in {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    cx.activate(true);
                });
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ScratchpadKind, named_rows};

    #[test]
    fn scratchpad_toggles_keep_the_name_and_only_new_names_create() {
        let pads = [("zeta", false), ("alpha", true)];
        let rows = named_rows(pads.into_iter(), "alpha");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].0, "Hide alpha");
        assert_eq!(rows[1].0, "Show zeta");
        assert!(
            matches!(&rows[0].1, ScratchpadKind::Named { name, create_only: false } if name == "alpha")
        );
        let rows = named_rows(pads.into_iter(), " beta ");
        assert!(
            matches!(&rows[2].1, ScratchpadKind::Named { name, create_only: true } if name == "beta")
        );
        assert_eq!(named_rows(pads.into_iter(), "invalid\nname").len(), 2);
    }
}
