use super::{SessionView, Workspace};
use crate::connection::RequestRejected;
use anyhow::{Context, Result};
use serde_json::json;

impl Workspace {
    pub(super) async fn restore_navigation(
        &mut self,
        session: &str,
        window: &str,
        block: &str,
        zoomed: Option<&str>,
        tiled_zoomed: Option<&str>,
    ) -> Result<()> {
        let view = self.layout_view(session).await?;
        let stale =
            || RequestRejected::local("stale_target", "A pane at this history entry has closed");
        let live = view
            .windows
            .iter()
            .find(|tab| tab.window_id == window)
            .ok_or_else(stale)?;
        for id in [Some(block), zoomed, tiled_zoomed].into_iter().flatten() {
            if !live
                .layers
                .iter()
                .flat_map(|layer| &layer.blocks)
                .any(|pane| pane.block_id == id)
            {
                return Err(stale().into());
            }
        }
        if self
            .state
            .view
            .as_ref()
            .is_none_or(|view| view.session_id != session)
        {
            self.select_session(session).await?;
        }
        if let Some(id) = live.zoomed_block_id.as_deref()
            && zoomed != Some(id)
        {
            self.rpc(
                "session.zoom_block",
                json!({"session_id":session,"block_id":id,"zoom":false}),
            )
            .await?;
        }
        if let Some(id) = live.tiled_zoomed_block_id.as_deref()
            && Some(id) != tiled_zoomed
            && Some(id) != live.zoomed_block_id.as_deref()
        {
            self.rpc(
                "session.zoom_block",
                json!({"session_id":session,"block_id":id,"zoom":false}),
            )
            .await?;
        }
        for id in [tiled_zoomed, zoomed.filter(|id| Some(*id) != tiled_zoomed)]
            .into_iter()
            .flatten()
        {
            self.rpc(
                "session.zoom_block",
                json!({"session_id":session,"block_id":id,"zoom":true}),
            )
            .await?;
        }
        self.navigate(session, Some(window), Some(block)).await
    }

    pub(super) async fn navigate(
        &mut self,
        session: &str,
        window: Option<&str>,
        block: Option<&str>,
    ) -> Result<()> {
        if self
            .state
            .view
            .as_ref()
            .is_none_or(|v| v.session_id != session)
        {
            self.select_session(session).await?;
        }
        if let Some(id) = block {
            self.rpc(
                "session.focus_block",
                json!({"session_id":session,"block_id":id}),
            )
            .await?;
        } else if let Some(id) = window {
            self.rpc(
                "session.focus_window",
                json!({"session_id":session,"window_id":id}),
            )
            .await?;
        } else if self.track_session_selection {
            self.record_selection().await?;
        }
        self.reconcile(true, true).await
    }

    pub(super) async fn open_onboarding(&mut self) -> Result<()> {
        // Identify the walkthrough by its creator. A user's session can have
        // the same label, and an existing walkthrough can have a different one.
        let ids: Vec<_> = self
            .state
            .sessions
            .iter()
            .map(|s| s.session_id.clone())
            .collect();
        for session in ids {
            let (_, snapshot) = match self
                .rpc("session.view", json!({"session_id":session}))
                .await
            {
                Err(e)
                    if e.downcast_ref::<RequestRejected>()
                        .and_then(RequestRejected::code)
                        == Some("session_not_found") =>
                {
                    continue;
                }
                reply => reply?,
            };
            let view: SessionView = serde_json::from_value(snapshot)?;
            if let Some(block) = view
                .windows
                .iter()
                .flat_map(|w| &w.layers)
                .flat_map(|l| &l.blocks)
                .find(|b| b.creator_name == "com.superlogical.onboarding")
            {
                return self.navigate(&session, None, Some(&block.block_id)).await;
            }
        }
        let (_, result) = self.rpc("session.create", json!({"label":"Welcome to Rex","initial_windows":[{
            "window_label":"Get Started with Rex","layout":{"block":{"flavor":"com.superlogical.onboarding.onboarding"}}
        }]})).await?;
        self.navigate(
            result["session_id"]
                .as_str()
                .context("onboarding session missing its ID")?,
            None,
            None,
        )
        .await
    }
}
