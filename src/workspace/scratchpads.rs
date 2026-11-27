//! Scratchpads use ordinary Rex floating layers and survive client disconnects.
use super::{SessionView, Workspace, WorkspaceLayer, WorkspaceWindow, terminal_layout};
use crate::connection::RequestRejected;
use anyhow::Result;
use serde_json::json;

const LABEL_PREFIX: &str = "Scratchpad · ";

#[derive(Clone, Debug, PartialEq)]
pub struct ScratchpadRequest {
    pub session: String,
    pub window: String,
    pub name: String,
    pub create_only: bool,
}

pub struct Scratchpad<'a> {
    pub name: &'a str,
    pub window: &'a WorkspaceWindow,
    pub layer: &'a WorkspaceLayer,
}

impl Scratchpad<'_> {
    pub fn is_active(&self, view: &SessionView) -> bool {
        self.layer.state.as_deref() != Some("minimized")
            && Some(&self.window.window_id) == view.active_window_id.as_ref()
            && self
                .layer
                .blocks
                .iter()
                .any(|block| Some(&block.block_id) == self.window.focused_block_id.as_ref())
    }
}

pub fn valid_scratchpad_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && !name.chars().any(char::is_control)
        && name.chars().count() + LABEL_PREFIX.chars().count() <= 128
}

impl SessionView {
    pub fn scratchpads(&self) -> impl Iterator<Item = Scratchpad<'_>> {
        self.windows.iter().flat_map(|window| {
            window
                .layers
                .iter()
                .filter(|layer| layer.kind == "floating")
                .filter_map(move |layer| {
                    let name = layer
                        .blocks
                        .iter()
                        .filter(|block| block.creator_name == "com.superlogical.terminal")
                        .filter_map(|block| block.label.strip_prefix(LABEL_PREFIX))
                        .find(|name| valid_scratchpad_name(name))?;
                    Some(Scratchpad {
                        name,
                        window,
                        layer,
                    })
                })
        })
    }
}

impl Workspace {
    pub(super) async fn toggle_scratchpad(
        &mut self,
        request: ScratchpadRequest,
        startup: Option<&[String]>,
    ) -> Result<()> {
        let ScratchpadRequest {
            session,
            window,
            name,
            create_only,
        } = request;
        let name = name.trim();
        if !valid_scratchpad_name(name) {
            return Err(RequestRejected::local(
                "invalid_name",
                "Enter a name that fits a Rex pane label",
            )
            .into());
        }
        if self
            .state
            .view
            .as_ref()
            .is_none_or(|view| view.session_id != session)
        {
            return Err(
                RequestRejected::local("stale_target", "The selected session has changed").into(),
            );
        }
        // Read the server again after any earlier action before resolving a name.
        let (_, snapshot) = self
            .rpc("session.view", json!({"session_id":session}))
            .await?;
        let view: SessionView = serde_json::from_value(snapshot)?;
        if !view.windows.iter().any(|tab| tab.window_id == window) {
            return Err(
                RequestRejected::local("stale_target", "The selected tab has closed").into(),
            );
        }
        let mut matches = view
            .scratchpads()
            .filter(|scratchpad| scratchpad.name == name);
        if let Some(scratchpad) = matches.next() {
            if create_only || matches.next().is_some() {
                return Err(RequestRejected::local(
                    "conflict",
                    "A scratchpad with that name already exists",
                )
                .into());
            }
            let hide = scratchpad.is_active(&view);
            self.rpc(
                "session.set_layer_state",
                json!({
                    "session_id":session, "layer_id":scratchpad.layer.layer_id,
                    "state": if hide { "minimized" } else { "normal" }, "focus":!hide
                }),
            )
            .await?;
        } else {
            let mut layout = terminal_layout(startup)?;
            layout["block"]["label"] = json!(format!("{LABEL_PREFIX}{name}"));
            self.rpc(
                "session.new_layer",
                json!({
                    "session_id":session, "window_id":window, "layout":layout,
                    "bounds":[0.12,0.14,0.76,0.68], "focus":true
                }),
            )
            .await?;
        }
        self.reconcile(false, true).await
    }
}
