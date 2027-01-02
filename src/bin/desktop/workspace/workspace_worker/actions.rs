use super::{
    OrderedScript, PerformReceipt, PinnedTab, WorkspaceUpdate, publication::Publication,
    report_action,
};
use anyhow::Result;
use rex_api::{
    Result as ApiResult,
    connection::{PromptResponder, ScriptHost},
    workspace::{LayoutAction, Workspace, WorkspaceAction, action::ActionReply},
};
use std::time::Duration;
use tokio::time::Instant;

pub(super) struct Request {
    pub(super) action: WorkspaceAction,
    pub(super) receipt: Option<PerformReceipt>,
    pub(super) hosts: Vec<ScriptHost>,
    pub(super) navigation: Option<u64>,
}

pub(super) enum Settlement<F> {
    Refused,
    Routed {
        ordered: OrderedScript,
        call_id: Option<String>,
        reply: F,
    },
    // Even a server rejection must reconcile. Reload replies follow the snapshot.
    Reconcile {
        reload: Option<(String, Result<(), String>)>,
    },
}

impl Request {
    pub(super) async fn dispatch(
        self,
        workspace: &mut Workspace,
        read_only: bool,
        pinned_tab: Option<&PinnedTab>,
        performed: &PromptResponder,
        updates: &async_channel::Sender<WorkspaceUpdate>,
        publication: &mut Publication,
    ) -> Result<Settlement<impl Future<Output = ApiResult<ActionReply>> + use<>>> {
        let Self {
            action,
            receipt,
            hosts,
            navigation,
        } = self;
        let stale = receipt.as_ref().is_some_and(|receipt| {
            let active = workspace
                .state()
                .view
                .as_ref()
                .map(|v| v.session_id.as_str());
            !receipt.matches_session(active)
        });
        let call_id = receipt.map(|receipt| receipt.call_id);
        let blocked = read_only
            && !matches!(
                action,
                WorkspaceAction::SelectSession(_)
                    | WorkspaceAction::Refresh
                    | WorkspaceAction::Layout(LayoutAction::ApplyKeymapDefaults(_))
            );
        if stale || blocked {
            let reason = if stale {
                "The requested session is no longer active"
            } else {
                "This window is read-only"
            };
            if let Some(id) = call_id {
                performed.performed(id, Err(("refused", reason)))?;
            }
            if !stale {
                let _ = updates.send(WorkspaceUpdate::Error(reason.into())).await;
            }
            if let Some(token) = navigation {
                let _ = updates
                    .send(WorkspaceUpdate::NavigationSettled {
                        token,
                        restored: false,
                    })
                    .await;
            }
            return Ok(Settlement::Refused);
        }
        if let WorkspaceAction::PerformServer {
            action,
            args,
            origin,
            block_id,
        } = action
        {
            let (id, reply) = workspace.begin_routed_action(
                &action,
                &args,
                origin,
                block_id.as_deref(),
                hosts,
            )?;
            return Ok(Settlement::Routed {
                ordered: OrderedScript {
                    id,
                    action,
                    deadline: Instant::now() + Duration::from_secs(35),
                },
                call_id,
                reply,
            });
        }
        let reload = matches!(action, WorkspaceAction::ReloadConfig);
        let outcome = if matches!(pinned_tab, Some(PinnedTab::Detached(_))) {
            workspace
                .apply_with_local_tabs(action)
                .await
                .map(|created| {
                    publication.tab = created.map(WorkspaceUpdate::LocalTabCreated);
                })
        } else {
            workspace.apply(action).await
        };
        publication.navigation = navigation.map(|token| (token, outcome.is_ok()));
        let reload = match (reload, call_id) {
            (true, Some(id)) => {
                let outcome = match outcome {
                    Ok(()) => Ok(()),
                    Err(error) if error.rejection().is_some() => Err(error.to_string()),
                    Err(error) => return Err(error.into()),
                };
                Some((id, outcome))
            }
            (_, call_id) => {
                report_action(outcome, call_id, performed, updates).await?;
                None
            }
        };
        Ok(Settlement::Reconcile { reload })
    }
}
