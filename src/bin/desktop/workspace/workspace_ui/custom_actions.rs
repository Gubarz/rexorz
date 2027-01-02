use super::*;
use crate::config::custom_actions::{Catalog, Spec};
use anyhow::{Context as _, Result};
use std::process::Stdio;
use tokio::io::{AsyncRead, AsyncReadExt};

enum Run {
    Command(
        WorkspaceCommands,
        Box<crate::workspace::workspace_worker::CustomActionRun>,
    ),
    Workflow(std::process::Command),
}

impl WorkspaceUi {
    pub(super) fn custom_action_available(&self) -> bool {
        !self.connection.identity.read_only
            && self.connection.session.commands.is_some()
            && self
                .connection
                .session
                .state
                .as_ref()
                .is_some_and(|state| state.view.is_some())
    }

    pub(super) fn command_action_available(&self) -> bool {
        self.active_id().is_some_and(|id| {
            self.tab()
                .into_iter()
                .flat_map(|tab| &tab.layers)
                .flat_map(|layer| &layer.blocks)
                .any(|block| {
                    block.block_id == id && block.creator_name == "com.superlogical.terminal"
                })
        })
    }

    pub(crate) fn test_custom_action(
        &mut self,
        args: &Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.activate_window();
        self.run_custom_action(cx.global::<Catalog>().resolve(args), None, window, cx);
    }

    pub(super) fn run_custom_action(
        &mut self,
        spec: Result<Spec>,
        mut reply: Option<PerformReply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let result = (|| -> Result<_> {
            anyhow::ensure!(
                self.custom_action_available(),
                "Open a writable Rex session"
            );
            let spec = spec?;
            let state = self
                .connection
                .session
                .state
                .as_ref()
                .context("Disconnected from Rex")?;
            let session = state.view.as_ref().context("No active Rex session")?;
            if let Some(lua) = &spec.lua {
                let client = state.client_id.as_deref().context("No Rex client ID")?;
                return Ok(Run::Workflow(rex_client::workflow::command(
                    &self.connection.identity.socket,
                    Some(&session.session_id),
                    self.active_id(),
                    Some(client),
                    lua,
                )?));
            }
            anyhow::ensure!(
                self.command_action_available(),
                "Focus a writable terminal before running a command action"
            );
            let tab = self.tab().context("No active Rex tab")?;
            let commands = self
                .connection
                .session
                .commands
                .clone()
                .context("Disconnected from Rex")?;
            Ok(Run::Command(
                commands,
                Box::new(crate::workspace::workspace_worker::CustomActionRun {
                    spec,
                    session: session.session_id.clone(),
                    window: tab.window_id.clone(),
                    prior: self.active_id().context("No focused terminal")?.to_owned(),
                    host: self.connection.identity.name.clone(),
                    remote: !self.connection.identity.is_local()
                        || !state.server.same_account_server_peer,
                }),
            ))
        })();
        let socket = self.connection.identity.socket.clone();
        cx.spawn_in(window, async move |view, cx| {
            let outcome = async {
                match result? {
                    Run::Command(commands, run) => {
                        let pane = commands.run_custom_action(*run).await?;
                        Ok(json!({"session_id":pane.session,"window_id":pane.window,"block_id":pane.block}))
                    }
                    Run::Workflow(command) => {
                        let runtime = crate::platform::runtime::shared()?;
                        if let Some(reply) = reply.take() {
                            reply.finish(Ok(json!({"status":"queued"})))?;
                        }
                        runtime.spawn(run_workflow(command)).await??;
                        Ok(Value::Null)
                    }
                }
            }.await;
            if let Some(message) = PerformReply::complete(reply, "custom_action", outcome) {
                let _ = view.update_in(cx, |ui, _, cx| {
                    if ui.connection.identity.socket == socket {
                        ui.connection_notice(Some(message), cx);
                    }
                });
            }
        }).detach();
    }
}

async fn run_workflow(command: std::process::Command) -> Result<()> {
    let mut command = tokio::process::Command::from(command);
    let mut child = command
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("Run the Lua workflow using the installed Rex CLI")?;
    let stderr = child.stderr.take().context("No workflow error stream")?;
    let (status, errors) = tokio::try_join!(child.wait(), read_output(stderr))?;
    anyhow::ensure!(
        status.success(),
        "Lua workflow failed ({status})\n{}",
        String::from_utf8_lossy(&errors).trim()
    );
    Ok(())
}

async fn read_output(reader: impl AsyncRead + Unpin) -> std::io::Result<Vec<u8>> {
    let limit = crate::config::custom_actions::MAX_OUTPUT;
    let mut output = Vec::new();
    reader
        .take((limit + 1) as u64)
        .read_to_end(&mut output)
        .await?;
    if output.len() > limit {
        return Err(std::io::Error::other("Lua workflow output exceeds 256 KiB"));
    }
    Ok(output)
}
