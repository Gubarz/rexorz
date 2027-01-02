//! Keep modal copy input on this workspace and never send its keystrokes to the PTY.
use super::{Caller, Sheet, WorkspaceUi};
use crate::terminal::worker::Command;
use anyhow::{Result, anyhow, ensure};
use gpui::{Context, Entity, Window};
use rex_commands::copy::{CopyAction, CopyCommand, CopyPrompt};
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::oneshot;

pub(super) struct CopyInput {
    pub(super) pane_id: String,
    pub(super) count: u32,
    instance: Arc<()>,
    prompt: Option<(CopyPrompt, u32)>,
}

impl CopyInput {
    fn accepts_digit(&self, digit: Option<u8>) -> bool {
        matches!(digit, Some(1..=9)) || (self.count > 0 && digit == Some(0))
    }

    fn take_count(&mut self, explicit: Option<u32>) -> u32 {
        let prefix = std::mem::take(&mut self.count);
        explicit.unwrap_or(prefix).max(1)
    }
}

impl WorkspaceUi {
    pub(super) fn can_copy(&self, action: &CopyAction) -> bool {
        if let CopyAction::Run {
            command: CopyCommand::Enter,
            ..
        } = action
        {
            return self.copy_input.is_none();
        }
        let Some(input) = &self.copy_input else {
            return false;
        };
        match action {
            CopyAction::Count(digit) => input.accepts_digit(*digit),
            CopyAction::Run { .. } | CopyAction::Prompt { .. } => true,
            CopyAction::OpenLink | CopyAction::PreviewLink => {
                self.picker.is_none() && self.active_id() == Some(input.pane_id.as_str())
            }
        }
    }

    pub(super) fn copy_command(
        &mut self,
        action: CopyAction,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(action, CopyAction::Prompt { .. }) && !self.can_open_action_sheet(caller) {
            return;
        }
        match (action, self.copy_input.as_mut()) {
            (CopyAction::OpenLink, _) => self.copy_cursor_link(false, caller, window, cx),
            (CopyAction::PreviewLink, _) => self.copy_cursor_link(true, caller, window, cx),
            (CopyAction::Run { command, count }, _) => self.run_copy(command, count, window, cx),
            (CopyAction::Count(Some(digit)), Some(input)) => {
                input.count = (input.count * 10 + u32::from(digit)).min(9999);
                cx.notify();
            }
            (CopyAction::Prompt { prompt, count }, Some(input)) => {
                let sheet = match prompt {
                    CopyPrompt::Find { .. } => Sheet::CopyCharacter,
                    CopyPrompt::Search { .. } => Sheet::CopySearch,
                };
                input.prompt = Some((prompt, input.take_count(count)));
                self.open_sheet(sheet, String::new(), window, cx);
            }
            (_, None) | (CopyAction::Count(None), _) => (),
        }
    }

    fn run_copy(
        &mut self,
        command: CopyCommand,
        count: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let enter = matches!(command, CopyCommand::Enter);
        let target = if enter {
            self.active_id()
        } else {
            self.copy_input.as_ref().map(|input| input.pane_id.as_str())
        };
        let Some(id) = target else { return };
        let Some(pane) = self.connection.pane_registry.terminals.get(id) else {
            return;
        };
        let exit = matches!(
            command,
            CopyCommand::Exit | CopyCommand::Yank | CopyCommand::CopyToLineEnd
        );
        let count = if enter {
            self.copy_input = Some(CopyInput {
                pane_id: id.to_owned(),
                count: 0,
                instance: Arc::new(()),
                prompt: None,
            });
            1
        } else if let Some(input) = &mut self.copy_input {
            input.take_count(count)
        } else {
            return;
        };
        pane.update(cx, |p, cx| {
            if enter {
                p.copy_input = true;
                p.clear_all_selection(cx);
                p.selection = None;
            }
            p.enqueue(Command::Copy { command, count }, cx);
            if exit {
                p.copy_input = false;
            }
        });
        if exit {
            self.copy_input = None;
        }
        if enter || exit {
            self.focus_terminal(window, cx);
            self.connection.session.keys.set_copy_mode(enter);
        }
        cx.notify();
    }

    fn copy_cursor_link(
        &mut self,
        preview: bool,
        caller: &mut Caller<'_>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(mode) = &self.copy_input else {
            return;
        };
        let pane_id = mode.pane_id.clone();
        let instance = mode.instance.clone();
        let Some(pane) = self
            .connection
            .pane_registry
            .terminals
            .get(&pane_id)
            .cloned()
        else {
            return;
        };
        let host = self.connection.identity.id;
        let pending = caller.take_reply();
        let (reply, ready) = oneshot::channel();
        pane.update(cx, |pane, cx| {
            pane.enqueue(Command::CopyCursorLink(reply), cx)
        });
        let entity = pane.entity_id();
        cx.spawn_in(window, async move |ui, cx| {
            let resolved = ready
                .await
                .map_err(|_| anyhow!("Copy Mode is no longer available"))
                .and_then(|result| result);
            let outcome = ui
                .update_in(cx, |ui, window, cx| {
                    ensure!(
                        ui.picker.is_none()
                            && ui.connection.identity.id == host
                            && ui.active_id() == Some(pane_id.as_str())
                            && ui
                                .copy_input
                                .as_ref()
                                .is_some_and(|mode| Arc::ptr_eq(&mode.instance, &instance)),
                        "Copy Mode is no longer active in that pane"
                    );
                    let pane = ui
                        .connection
                        .pane_registry
                        .terminals
                        .get(&pane_id)
                        .filter(|pane| pane.entity_id() == entity)
                        .ok_or_else(|| anyhow!("Copy Mode is no longer active in that pane"))?;
                    let outcome = resolved.and_then(|link| {
                        let link =
                            link.ok_or_else(|| anyhow!("No link or file path under the cursor"))?;
                        ui.show_copy_link(pane, link, preview, window, cx)
                    });
                    ui.connection_notice(outcome.as_ref().err().map(ToString::to_string), cx);
                    outcome
                })
                .and_then(|result| result);
            if let Some(reply) = pending {
                let _ = match outcome {
                    Ok(()) => reply.finish(Ok(Value::Null)),
                    Err(error) => reply.finish(Err(("failed", &error.to_string()))),
                };
            }
        })
        .detach();
    }

    fn show_copy_link(
        &self,
        pane: &Entity<crate::terminal::terminal_pane::TerminalPane>,
        link: String,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let file = crate::terminal::preview::is_file_link(&link);
        ensure!(
            file || url::Url::parse(&link)
                .is_ok_and(|url| matches!(url.scheme(), "http" | "https")),
            "Copy Mode supports web links and file paths"
        );
        let pane = pane.read(cx);
        let forwards = pane.endpoint.remote_forwards.clone();
        if !file && !preview {
            let session = pane.session.clone();
            let block = pane.endpoint.block.clone();
            let read_only = pane.read_only;
            crate::terminal::preview::open_workspace_link(
                &link,
                forwards.as_ref(),
                session.as_deref(),
                &block,
                read_only,
                window,
                cx,
            );
            return Ok(());
        }
        let source = pane
            .preview_source(cx)
            .ok_or_else(|| anyhow!("Wait for the terminal to connect"))?;
        crate::terminal::preview::open(source, vec![link], 0, forwards, cx)
    }

    pub(super) fn copy_query(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let request = self
            .copy_input
            .as_mut()
            .and_then(|input| input.prompt.take());
        self.close_sheet(window, cx);
        if let Some((prompt, count)) = request {
            self.run_copy(prompt.finish(text), Some(count), window, cx);
        }
    }

    pub(super) fn leave_previous_copy(&mut self, next: Option<&str>, cx: &mut Context<Self>) {
        if let Some(mode) = self.copy_input.as_ref()
            && Some(mode.pane_id.as_str()) != next
        {
            if let Some(pane) = self.connection.pane_registry.terminals.get(&mode.pane_id) {
                pane.update(cx, |p, cx| {
                    p.copy_input = false;
                    p.enqueue(
                        Command::Copy {
                            command: CopyCommand::Exit,
                            count: 1,
                        },
                        cx,
                    );
                });
            }
            self.copy_input = None;
            self.connection.session.keys.set_copy_mode(false);
            if self
                .picker
                .as_ref()
                .is_some_and(|p| matches!(p.kind, Sheet::CopySearch | Sheet::CopyCharacter))
            {
                self.picker = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CopyInput;
    use std::sync::Arc;

    fn with_prefix(count: u32) -> CopyInput {
        CopyInput {
            pane_id: "pane".into(),
            count,
            instance: Arc::new(()),
            prompt: None,
        }
    }

    #[test]
    fn zero_only_extends_an_existing_prefix() {
        for count in [0, 42] {
            let input = with_prefix(count);
            assert_eq!(input.accepts_digit(Some(0)), count > 0);
            assert!(input.accepts_digit(Some(1)));
            assert!(input.accepts_digit(Some(9)));
            assert!(!input.accepts_digit(None));
            assert!(!input.accepts_digit(Some(10)));
        }
    }

    #[test]
    fn explicit_and_implicit_counts_both_consume_the_prefix() {
        let mut input = with_prefix(42);
        assert_eq!(input.take_count(Some(3)), 3);
        assert_eq!(input.take_count(None), 1);
        input.count = 42;
        assert_eq!(input.take_count(None), 42);
        assert_eq!(input.take_count(None), 1);
    }
}
