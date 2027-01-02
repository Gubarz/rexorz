use super::{HostConnection, Picker, Sheet, TerminalPane, WorkspaceUi};
use gpui::{Context, Entity, EntityId, Task, Window};
use uuid::Uuid;

pub(in crate::workspace::workspace_ui) struct SendKey {
    pane: EntityId,
    pending: Option<Task<()>>,
}

impl SendKey {
    pub(in crate::workspace::workspace_ui) fn new(pane: EntityId) -> Self {
        Self {
            pane,
            pending: None,
        }
    }

    pub(super) fn target<'a>(
        &self,
        active: Option<&str>,
        connection: &'a HostConnection,
    ) -> Option<&'a Entity<TerminalPane>> {
        connection
            .pane_registry
            .terminals
            .get(active?)
            .filter(|p| p.entity_id() == self.pane)
    }

    pub(super) fn submit(
        &mut self,
        owner: Uuid,
        pane: &Entity<TerminalPane>,
        chord: &str,
        window: &mut Window,
        cx: &mut Context<WorkspaceUi>,
    ) -> anyhow::Result<()> {
        if self.pending.is_some() {
            return Ok(());
        }
        let accepted = pane.update(cx, |pane, cx| pane.send_chord(chord, cx))?;
        self.pending = Some(cx.spawn_in(window, async move |view, cx| {
            let result = accepted.await;
            let _ = view.update_in(cx, |ui, window, cx| {
                let Some(Picker {
                    id,
                    kind: Sheet::SendKey(dialog),
                    key_error,
                    ..
                }) = &mut ui.picker
                else {
                    return;
                };
                if !dialog.finish(owner, *id) {
                    return;
                }
                match result {
                    Ok(()) => ui.close_sheet(window, cx),
                    Err(error) => {
                        *key_error = Some(error.to_string());
                        cx.notify();
                    }
                }
            });
        }));
        Ok(())
    }

    fn finish(&mut self, owner: Uuid, current: Uuid) -> bool {
        owner == current && self.pending.take().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::SendKey;
    use gpui::{EntityId, Task};
    use uuid::Uuid;

    #[test]
    fn stale_acknowledgement_cannot_finish_a_reopened_dialog() {
        let mut dialog = SendKey::new(EntityId::from(1));
        let current = Uuid::new_v4();
        dialog.pending = Some(Task::ready(()));
        assert!(!dialog.finish(Uuid::new_v4(), current));
        assert!(dialog.pending.is_some());
        assert!(dialog.finish(current, current));
        assert!(!dialog.finish(current, current));
    }
}
