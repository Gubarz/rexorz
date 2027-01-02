use super::{Command, WorkspaceCommands, WorkspaceUpdate};
use rex_api::{
    Result,
    prompt::{PerformRequest, PromptEvent},
    workspace::Workspace,
};
use std::sync::{Arc, atomic::AtomicU64};
use tokio::sync::{Notify, mpsc, watch};

/// These receivers belong to one handshake. Dropping them on disconnect prevents
/// commands from an old window snapshot from reaching a replacement connection.
pub(super) struct Receivers {
    pub(super) actions: mpsc::UnboundedReceiver<Command>,
    pub(super) prompts: Option<mpsc::UnboundedReceiver<PromptEvent>>,
    pub(super) performances: mpsc::UnboundedReceiver<PerformRequest>,
}

pub(super) fn register(
    workspace: &Workspace,
    read_only: bool,
    first_snapshot: Arc<Notify>,
    script_status: watch::Receiver<String>,
) -> Result<(WorkspaceCommands, Receivers)> {
    let (sender, actions) = mpsc::unbounded_channel();
    let (perform_responder, performances) = workspace.enable_perform()?;
    let (prompt_responder, prompts) = if read_only {
        (None, None)
    } else {
        let (responder, events) = workspace.enable_prompts()?;
        (Some(responder), Some(events))
    };
    let commands = WorkspaceCommands {
        sender,
        prompt_responder,
        perform_responder,
        clipboard_events: workspace.clipboard_events(),
        next_geometry_request: Arc::new(AtomicU64::new(1)),
        first_snapshot,
        script_status,
    };
    Ok((
        commands,
        Receivers {
            actions,
            prompts,
            performances,
        },
    ))
}

// Only the ordered command loop can report the transport error and end the handshake.
pub(super) async fn forward_prompts(
    mut prompts: Option<mpsc::UnboundedReceiver<PromptEvent>>,
    yield_script: mpsc::UnboundedSender<String>,
    updates: &async_channel::Sender<WorkspaceUpdate>,
) {
    if let Some(events) = prompts.as_mut() {
        while let Some(event) = events.recv().await {
            if let PromptEvent::Requested(prompt) = &event {
                let _ = yield_script.send(prompt.action.clone());
            }
            if updates.send(WorkspaceUpdate::Prompt(event)).await.is_err() {
                break;
            }
        }
    }
    std::future::pending::<()>().await
}

pub(super) async fn forward_perform(
    mut requests: mpsc::UnboundedReceiver<PerformRequest>,
    updates: &async_channel::Sender<WorkspaceUpdate>,
) {
    while let Some(request) = requests.recv().await {
        if updates
            .send(WorkspaceUpdate::Perform(request))
            .await
            .is_err()
        {
            break;
        }
    }
    std::future::pending::<()>().await
}

#[cfg(test)]
mod tests {
    use super::{WorkspaceUpdate, forward_perform, forward_prompts};
    use futures_util::poll;
    use rex_api::prompt::{PromptEvent, PromptKind, PromptRequest};
    use std::pin::pin;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn prompt_yields_before_waiting_for_ui_capacity() {
        let (updates, received) = async_channel::bounded(1);
        updates
            .try_send(WorkspaceUpdate::SplitRatioOverridden)
            .unwrap();
        let (prompts, events) = mpsc::unbounded_channel();
        let (yield_script, mut yielded) = mpsc::unbounded_channel();
        prompts
            .send(PromptEvent::Requested(PromptRequest {
                call_id: "call".into(),
                action: "asking".into(),
                title: "Name".into(),
                placeholder: None,
                confirm: None,
                kind: PromptKind::Input {
                    value: String::new(),
                },
                timeout_ms: 1000,
            }))
            .unwrap();
        drop(prompts);
        let mut forward = pin!(forward_prompts(Some(events), yield_script, &updates));
        assert!(poll!(forward.as_mut()).is_pending());
        assert_eq!(yielded.try_recv().unwrap(), "asking");
        assert!(matches!(
            received.try_recv(),
            Ok(WorkspaceUpdate::SplitRatioOverridden)
        ));
        assert!(poll!(forward.as_mut()).is_pending());
        assert!(matches!(
            received.try_recv(),
            Ok(WorkspaceUpdate::Prompt(PromptEvent::Requested(prompt))) if prompt.call_id == "call"
        ));
        assert!(yielded.try_recv().is_err());
    }

    #[tokio::test]
    async fn closed_or_disabled_callbacks_do_not_end_the_handshake() {
        let (updates, received) = async_channel::bounded(1);
        let (perform, requests) = mpsc::unbounded_channel();
        let (yield_script, _yielded) = mpsc::unbounded_channel();
        drop(perform);
        assert!(poll!(pin!(forward_perform(requests, &updates))).is_pending());
        assert!(poll!(pin!(forward_prompts(None, yield_script, &updates))).is_pending());
        assert!(received.is_empty());
    }
}
