//! Keep modal copy input on this workspace and never send its keystrokes to the PTY.
use super::*;
use crate::terminal::worker::Command;
use anyhow::{Result, anyhow, ensure};
use std::sync::Arc;
use tokio::sync::oneshot;

pub(super) struct CopyInput {
    pub(super) pane_id: String,
    pub(super) count: u32,
    instance: Arc<()>,
    prompt: Option<(String, Value, u32)>,
}

impl WorkspaceUi {
    pub(super) fn can_copy(&self, action: &str, args: &Value) -> bool {
        if action == "enter" {
            return self.copy_input.is_none()
                && self
                    .active_id()
                    .is_some_and(|id| self.connection.pane_registry.terminals.contains_key(id));
        }
        let Some(input) = &self.copy_input else {
            return false;
        };
        match action {
            "count" => {
                matches!(args["digit"].as_u64(), Some(1..=9))
                    || (input.count > 0 && args["digit"] == 0)
            }
            "exit" | "select" | "swap_ends" | "move" | "yank" | "copy_to_line_end" | "search"
            | "search_again" | "find" | "find_again" => true,
            "open_link" | "preview_link" => {
                self.picker.is_none() && self.active_id() == Some(input.pane_id.as_str())
            }
            _ => false,
        }
    }

    pub(super) fn copy_command(
        &mut self,
        action: &str,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(action, "open_link" | "preview_link") {
            self.copy_cursor_link(action == "preview_link", window, cx);
            return;
        }
        let Some(id) = self.active_id().map(str::to_owned) else {
            return;
        };
        let Some(pane) = self.connection.pane_registry.terminals.get(&id).cloned() else {
            return;
        };
        if action == "enter" {
            self.copy_input = Some(CopyInput {
                pane_id: id,
                count: 0,
                instance: Arc::new(()),
                prompt: None,
            });
            pane.update(cx, |p, cx| {
                p.copy_input = true;
                p.clear_all_selection(cx);
                p.selection = None;
                p.enqueue(
                    Command::Copy {
                        action: action.into(),
                        args: Value::Null,
                        count: 1,
                    },
                    cx,
                );
            });
            self.focus_terminal(window, cx);
        } else if let Some(input) = self.copy_input.as_mut() {
            if action == "count" {
                input.count = (input.count * 10
                    + args["digit"].as_u64().unwrap_or_default().min(9) as u32)
                    .min(9999);
            } else {
                let count = args["count"]
                    .as_u64()
                    .map_or(input.count, |n| n.min(9999) as u32)
                    .max(1);
                input.count = 0;
                if matches!(action, "find" | "search") && args.get("text").is_none() {
                    input.prompt = Some((action.into(), args.clone(), count));
                    self.open_sheet(
                        if action == "find" {
                            Sheet::CopyCharacter
                        } else {
                            Sheet::CopySearch
                        },
                        String::new(),
                        window,
                        cx,
                    );
                } else {
                    pane.update(cx, |p, cx| {
                        p.enqueue(
                            Command::Copy {
                                action: action.into(),
                                args: args.clone(),
                                count,
                            },
                            cx,
                        )
                    });
                    if matches!(action, "exit" | "yank" | "copy_to_line_end") {
                        self.copy_input = None;
                        pane.update(cx, |p, _| p.copy_input = false);
                        self.focus_terminal(window, cx);
                    }
                }
            }
        }
        self.connection
            .session
            .keys
            .set_copy_mode(self.copy_input.is_some());
        cx.notify();
    }

    fn copy_cursor_link(&mut self, preview: bool, window: &mut Window, cx: &mut Context<Self>) {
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
        let pending = self
            .external_call
            .take()
            .zip(self.connection.session.commands.clone());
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
            if let Some((request, commands)) = pending {
                let message = outcome.err().map(|error| error.to_string());
                let reply = message
                    .as_deref()
                    .map_or(Ok(Value::Null), |error| Err(("failed", error)));
                let _ = commands.reply_perform(request.call_id, reply);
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
        if let Some((action, mut args, count)) = request {
            args["text"] = Value::String(text);
            args["count"] = count.into();
            self.copy_command(&action, &args, window, cx);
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
                            action: "exit".into(),
                            args: Value::Null,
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
