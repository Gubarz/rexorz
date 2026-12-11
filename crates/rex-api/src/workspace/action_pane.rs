use super::{SHELL_FLAVOR, SessionView, SplitDirection, Workspace};
use crate::connection::{Input, revision};
use anyhow::{Context, Result};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalExit {
    pub session: String,
    pub block: String,
    pub code: Option<i64>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActionPane {
    pub session: String,
    pub window: String,
    pub block: String,
}

pub enum ActionPlacement {
    Floating([f32; 4]),
    Split {
        anchor: String,
        direction: SplitDirection,
        before: bool,
        ratio: f32,
    },
    Tab,
}

impl Workspace {
    pub async fn spawn_action_pane(
        &mut self,
        session: String,
        window: String,
        placement: ActionPlacement,
        block: Value,
    ) -> Result<ActionPane> {
        let layout = json!({"block":block});
        let (method, args) = match placement {
            ActionPlacement::Floating(bounds) => (
                "session.new_layer",
                json!({"session_id": session, "window_id":window, "bounds":bounds, "focus":true, "layout":layout}),
            ),
            ActionPlacement::Split {
                anchor,
                direction,
                before,
                ratio,
            } => (
                "session.new_split",
                json!({"session_id":session, "anchor_id":anchor, "direction":direction, "side":if before { "before" } else { "after" }, "ratio":ratio, "focus":true, "layout":layout}),
            ),
            ActionPlacement::Tab => (
                "session.new_window",
                json!({"session_id":session, "layout":layout}),
            ),
        };
        let (_, value) = self.rpc(method, args).await?;
        let block = value["block_ids"][0]
            .as_str()
            .context("Rex did not return the new pane ID")?
            .to_owned();
        let window = value["window_id"]
            .as_str()
            .map(str::to_owned)
            .unwrap_or(window);
        Ok(ActionPane {
            session,
            window,
            block,
        })
    }

    pub async fn action_session(&mut self, session: &str) -> Result<SessionView> {
        let (_, value) = self
            .rpc("session.view", json!({"session_id":session}))
            .await?;
        serde_json::from_value(value).context("Read action session")
    }

    pub async fn close_action_pane(&mut self, pane: &ActionPane) -> Result<()> {
        self.rpc(
            "block.close",
            json!({"session_id":pane.session, "block_id":pane.block}),
        )
        .await?;
        Ok(())
    }

    pub fn queue_action_cleanup(
        &mut self,
        session: &str,
        window: &str,
        command: &[&str],
    ) -> Result<()> {
        let id = self.request_id()?;
        self.socket.start_request(
            id.to_string(),
            "session.new_layer",
            json!({
                "session_id":session, "window_id":window, "bounds":[0.0,0.0,0.05,0.05],
                "focus":false, "layout":{"block":{"flavor":SHELL_FLAVOR,"options":{
                    "shell":"none","command":command,
                    "exit":{"on_completion":true,"quick_exit_threshold_ms":0}
                }}}
            }),
        )?;
        Ok(())
    }

    pub async fn capture_action_pane(
        &mut self,
        pane: &ActionPane,
        visible_only: bool,
    ) -> Result<String> {
        let mut args = json!({"format":"text", "trim":true, "unwrap":true});
        if visible_only {
            args["area"] = json!({"from":{"tag":"active", "x":0, "y":0}});
        }
        let (_, response) = self
            .rpc(
                "com.superlogical.terminal.format",
                json!({
                    "session_id":pane.session, "block_id":pane.block,
                    "args":args,
                }),
            )
            .await?;
        Ok(response["content"]
            .as_str()
            .context("Rex did not return captured terminal text")?
            .to_owned())
    }

    pub async fn deliver_custom_action(
        &mut self,
        session: &str,
        block: &str,
        text: String,
        raw: bool,
        submit: bool,
    ) -> Result<()> {
        let view = self.action_session(session).await?;
        anyhow::ensure!(
            view.windows
                .iter()
                .flat_map(|tab| &tab.layers)
                .flat_map(|layer| &layer.blocks)
                .any(|pane| pane.block_id == block
                    && pane.creator_name == "com.superlogical.terminal"),
            "The custom action’s target terminal was closed"
        );
        if self
            .state
            .view
            .as_ref()
            .is_some_and(|active| active.session_id == session)
        {
            self.rpc(
                "session.focus_block",
                json!({"session_id":session, "block_id":block}),
            )
            .await?;
        }
        if raw {
            self.rpc(
                "com.superlogical.terminal.write",
                json!({"session_id":session,"block_id":block,"args":{"data":text}}),
            )
            .await?;
        } else if submit && self.socket.revision() >= revision::TERMINAL_INPUT {
            self.rpc(
                "com.superlogical.terminal.input",
                json!({"session_id":session, "block_id":block,
                    "args":{"parts":[{"paste":text},{"key":"enter"}]}}),
            )
            .await?;
        } else {
            let (method, args) = Input::Paste(text).into_request(session, block)?;
            self.rpc(method, args).await?;
            if submit {
                let (method, args) = Input::DirectKey(json!({
                    "key":"enter", "text":"", "unshifted_codepoint":0, "mods":"",
                    "consumed_mods":"", "action":"press", "composing":false
                }))
                .into_request(session, block)?;
                self.rpc(method, args).await?;
            }
        }
        Ok(())
    }

    pub fn take_terminal_exits(&mut self) -> Vec<TerminalExit> {
        self.pending.terminal_exits.drain(..).collect()
    }
}
