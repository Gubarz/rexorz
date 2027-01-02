use super::{PerformReceipt, PinnedTab, WorkspaceUpdate, publication::Publication, report_action};
use anyhow::{Context, Result};
use futures_util::{StreamExt, stream::FuturesUnordered};
use rex_api::{
    Result as ApiResult,
    connection::{PromptResponder, ScriptHost},
    workspace::{LayoutAction, Workspace, WorkspaceAction, action::ActionReply},
};
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

pub(super) struct Request {
    pub(super) action: WorkspaceAction,
    pub(super) receipt: Option<PerformReceipt>,
    pub(super) hosts: Vec<ScriptHost>,
    pub(super) navigation: Option<u64>,
}

pub(super) enum Settlement<F> {
    Refused,
    Routed {
        id: u64,
        action: String,
        reply: F,
    },
    // Even a server rejection must reconcile. Reload replies follow the snapshot.
    Reconcile {
        reload: Option<(String, Result<(), String>)>,
    },
}

pub(super) struct ScriptReply {
    id: u64,
    pub(super) call_id: Option<String>,
    pub(super) result: ApiResult<ActionReply>,
}

struct OrderedScript {
    id: u64,
    action: String,
    deadline: Instant,
}

/// A prompt lets later commands proceed while its script remains in flight.
pub(super) struct Scripts<F> {
    replies: FuturesUnordered<F>,
    ordered: Option<OrderedScript>,
}

impl<F: Future<Output = ScriptReply>> Scripts<F> {
    pub(super) fn new() -> Self {
        Self {
            replies: FuturesUnordered::new(),
            ordered: None,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.replies.is_empty()
    }

    pub(super) fn is_blocking(&self) -> bool {
        self.ordered.is_some()
    }

    pub(super) fn push(&mut self, id: u64, action: String, reply: F) {
        self.ordered = Some(OrderedScript {
            id,
            action,
            deadline: Instant::now() + Duration::from_secs(35),
        });
        self.replies.push(reply);
    }

    pub(super) fn prompt(&mut self, name: &str) {
        let _ = self
            .ordered
            .take_if(|script| name.is_empty() || script.action == name);
    }

    pub(super) async fn next(&mut self) -> Result<Option<ScriptReply>> {
        let reply = match &self.ordered {
            Some(script) => timeout_at(script.deadline, self.replies.next())
                .await
                .context("timed out waiting for client.action")?,
            None => self.replies.next().await,
        };
        // A yielded script may finish while a later call to the same action blocks.
        if let Some(reply) = &reply {
            let _ = self.ordered.take_if(|script| script.id == reply.id);
        }
        Ok(reply)
    }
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
    ) -> Result<Settlement<impl Future<Output = ScriptReply> + use<>>> {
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
                id,
                action,
                reply: async move {
                    ScriptReply {
                        id,
                        call_id,
                        result: reply.await,
                    }
                },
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

#[cfg(test)]
mod tests {
    use super::{ScriptReply, Scripts};
    use anyhow::Result;
    use rex_api::{ApiError, workspace::action::ActionReply};
    use std::time::Duration;
    use tokio::{sync::oneshot, time};

    async fn completion(id: u64, reply: oneshot::Receiver<ActionReply>) -> ScriptReply {
        ScriptReply {
            id,
            call_id: Some(id.to_string()),
            result: reply.await.map_err(ApiError::from),
        }
    }

    #[tokio::test]
    async fn unanswered_action_times_out_only_while_blocking_the_queue() -> Result<()> {
        let mut scripts = Scripts::new();
        let (respond, reply) = oneshot::channel();
        scripts.push(1, "asking".into(), completion(1, reply));
        scripts.prompt("unrelated");
        assert!(scripts.is_blocking());
        scripts.ordered.as_mut().unwrap().deadline = time::Instant::now();
        let expired = time::timeout(Duration::from_secs(1), scripts.next()).await?;
        assert!(matches!(expired, Err(error) if error.is::<time::error::Elapsed>()));

        scripts.prompt("");
        assert!(!scripts.is_blocking());
        let yielded = scripts.next();
        tokio::pin!(yielded);
        assert!(time::timeout(Duration::ZERO, &mut yielded).await.is_err());
        respond.send(ActionReply::default()).unwrap();
        assert!(yielded.await?.unwrap().result.is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn late_reply_cannot_release_or_extend_a_new_call_to_the_same_action() -> Result<()> {
        let mut scripts = Scripts::new();
        let (first, reply) = oneshot::channel();
        scripts.push(1, "asking".into(), completion(1, reply));
        scripts.prompt("asking");
        assert!(!scripts.is_blocking());
        assert!(!scripts.is_empty());

        let (second, reply) = oneshot::channel();
        scripts.push(2, "asking".into(), completion(2, reply));
        let deadline = scripts.ordered.as_ref().unwrap().deadline;
        first.send(ActionReply::default()).unwrap();
        let late = scripts.next().await?.unwrap();
        assert_eq!(late.call_id.as_deref(), Some("1"));
        assert!(scripts.is_blocking());
        assert_eq!(scripts.ordered.as_ref().unwrap().deadline, deadline);

        drop(second);
        let failed = scripts.next().await?.unwrap();
        assert_eq!(failed.call_id.as_deref(), Some("2"));
        assert!(matches!(failed.result, Err(ApiError::Closed)));
        assert!(!scripts.is_blocking());
        assert!(scripts.is_empty());
        Ok(())
    }
}
