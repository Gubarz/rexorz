use super::{Command, MAX_PENDING_INPUTS, PinnedTab, Streams, WorkspaceLaunch};
use rex_api::{
    ApiError, Result,
    connection::{Input, LocalPeer},
    workspace::Workspace,
};
use std::{collections::VecDeque, time::Duration};
use tokio::{
    sync::{Notify, oneshot},
    time,
};

// Queue ownership before focus history and before the UI can submit input.
// Neither reply may borrow the workspace while the worker services commands.
pub(super) fn begin(
    workspace: &mut Workspace,
    streams: &mut Streams,
    launch: &WorkspaceLaunch,
    registering: bool,
) -> Result<(
    Claim,
    impl Future<Output = Result<()>> + use<>,
    impl Future<Output = Result<()>> + use<>,
)> {
    if launch.remote {
        let tab = launch.pinned_tab.as_ref().map(|pin| match pin {
            PinnedTab::Detached(id) | PinnedTab::QuickTerminal(id) => id.as_str(),
        });
        streams.prefetch(workspace, tab);
    }
    let target = streams.prefetched_key().filter(|_| registering).cloned();
    let ownership = target
        .as_ref()
        .map(|(session, block)| workspace.preclaim_terminal(session, block))
        .transpose()?;
    let focus = if registering {
        workspace.begin_focus_history()?
    } else {
        None
    };
    Ok((
        Claim::new(target),
        async move {
            if let Some(receipt) = ownership {
                receipt.await?;
            }
            Ok(())
        },
        async move {
            if let Some(receipt) = focus
                && let Err(error) = receipt.await
                && error.rejection().is_none()
            {
                return Err(error);
            }
            Ok(())
        },
    ))
}

pub(super) fn wait_for_snapshot(
    first: &Notify,
    remote: bool,
    has_view: bool,
) -> impl Future<Output = ()> + '_ {
    // Start the deadline before Connected, even if the scheduler cannot poll us yet.
    let timeout = time::sleep(match (remote, has_view) {
        (true, true) => Duration::from_millis(500),
        (false, true) => Duration::from_millis(100),
        (_, false) => Duration::ZERO,
    });
    async move {
        tokio::select! {
            _ = first.notified() => (),
            _ = timeout => (),
        }
        if remote && has_view {
            time::sleep(Duration::from_millis(100)).await;
        }
    }
}

pub(super) async fn complete(
    workspace: &mut Workspace,
    peer: Option<LocalPeer>,
    remote: bool,
    read_only: bool,
) -> anyhow::Result<()> {
    workspace.complete_bootstrap(peer).await?;
    crate::platform::perf_trace::mark("t_workspace_metadata_ready");
    if !read_only {
        if workspace.state().server.same_account_server_peer {
            tokio::task::spawn_blocking(crate::platform::shell_integration::prepare).await?;
        }
        if !remote {
            workspace.enable_focus_history().await?;
        }
    }
    Ok(())
}

type InputRequest = (String, String, Input, oneshot::Sender<Result<()>>);

/// Only the prefetched terminal's layout must wait for its ownership reply.
pub(super) struct Claim {
    target: Option<(String, String)>,
    waiting: VecDeque<InputRequest>,
}

impl Claim {
    fn new(target: Option<(String, String)>) -> Self {
        Self {
            target,
            waiting: VecDeque::new(),
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.target.is_some()
    }

    pub(super) fn is_idle(&self) -> bool {
        !self.pending() && self.waiting.is_empty()
    }

    pub(super) fn admit(&mut self, request: InputRequest) -> Option<InputRequest> {
        let Some((session, block)) = &self.target else {
            return Some(request);
        };
        let (target_session, target_block, input, _) = &request;
        if session != target_session || block != target_block || !input.requires_ownership() {
            return Some(request);
        }
        if self.waiting.len() < MAX_PENDING_INPUTS {
            self.waiting.push_back(request);
        } else {
            let (_, _, _, reply) = request;
            let _ = reply.send(Err(ApiError::Protocol(
                "Too many pending terminal layout requests".into(),
            )));
        }
        None
    }

    pub(super) async fn settle(
        &mut self,
        result: Result<()>,
        workspace: &mut Workspace,
        streams: &Streams,
    ) -> Result<()> {
        let accepted = result.is_ok();
        if let Some(key) = self.finish(result)? {
            if accepted {
                workspace.accept_preclaim(&key.0, &key.1);
            }
            if !streams.reserves(&key) {
                workspace.release_terminal(&key.0, &key.1).await?;
            }
        }
        Ok(())
    }

    fn finish(&mut self, result: Result<()>) -> Result<Option<(String, String)>> {
        if let Err(error) = result {
            let Some(rejected) = error.rejection() else {
                return Err(error);
            };
            for (_, _, _, reply) in self.waiting.drain(..) {
                let _ = reply.send(Err(rejected.clone().into()));
            }
        }
        Ok(self.target.take())
    }

    /// The actor polls this before fresh commands, under its normal in-flight limit.
    pub(super) fn next_ready(&mut self) -> Option<Command> {
        if self.pending() {
            return None;
        }
        let (session, block, input, reply) = self.waiting.pop_front()?;
        Some(Command::Input(session, block, input, reply))
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_server::Server;
    use super::{
        ApiError, Claim, Command, Duration, Input, InputRequest, MAX_PENDING_INPUTS, Notify,
        Result, Streams, Workspace, WorkspaceLaunch, begin, oneshot, time, wait_for_snapshot,
    };
    use anyhow::Context;
    use futures_util::FutureExt;
    use rex_api::connection::{TerminalTheme, ThemeScheme};
    use serde_json::{Value, json};

    #[tokio::test]
    async fn first_snapshot_releases_local_metadata_but_remote_views_keep_the_grace_period()
    -> anyhow::Result<()> {
        let first = Notify::new();
        first.notify_one();
        assert!(
            wait_for_snapshot(&first, false, true)
                .now_or_never()
                .is_some()
        );

        first.notify_one();
        let remote = wait_for_snapshot(&first, true, true);
        tokio::pin!(remote);
        assert!(remote.as_mut().now_or_never().is_none());
        time::timeout(Duration::from_secs(2), remote).await?;

        // No renderer notification. The original deadline must still wake the worker.
        let started = time::Instant::now();
        time::timeout(
            Duration::from_secs(2),
            wait_for_snapshot(&first, false, true),
        )
        .await?;
        assert!(started.elapsed() >= Duration::from_millis(100));
        Ok(())
    }

    #[tokio::test]
    async fn late_claim_is_released_when_shutdown_already_dropped_the_prefetch()
    -> anyhow::Result<()> {
        let server = Server::start()?;
        server.rex(&["new", "--shell=none", "startup", "--", "/bin/cat"])?;
        let (mut workspace, _) = Workspace::bootstrap(&server.socket, None, None).await?;
        let launch = WorkspaceLaunch {
            remote: true,
            ..Default::default()
        };
        let mut streams = Streams::default();
        let (mut claim, ownership, focus) = begin(&mut workspace, &mut streams, &launch, true)?;
        let (session, block) = streams.prefetched_key().context("no prefetch")?.clone();
        let params = json!({"block_id":block,"args":{}}).to_string();
        let size = || -> anyhow::Result<Value> {
            let response = server.rex(&[
                "api",
                "call",
                "-s",
                &session,
                "com.superlogical.terminal.size",
                &params,
            ])?;
            Ok(serde_json::from_str(&response)?)
        };
        streams.release_prefetch(&mut workspace).await?;
        assert!(streams.is_empty());
        assert!(!claim.is_idle());
        let (result, registration) = time::timeout(Duration::from_secs(5), async {
            tokio::join!(ownership, focus)
        })
        .await?;
        registration?;
        let client = workspace
            .state()
            .client_id
            .as_deref()
            .context("missing client")?;
        assert_eq!(size()?["owner"], client);
        claim.settle(result, &mut workspace, &streams).await?;
        assert!(claim.is_idle());
        assert!(size()?["owner"].is_null());
        Ok(())
    }

    fn resize(cols: u16) -> Input {
        Input::Resize {
            cols,
            rows: 24,
            cell_width_px: 8,
            cell_height_px: 16,
        }
    }

    fn request(
        session: &str,
        block: &str,
        input: Input,
    ) -> (InputRequest, oneshot::Receiver<Result<()>>) {
        let (reply, receipt) = oneshot::channel();
        ((session.into(), block.into(), input, reply), receipt)
    }

    #[test]
    fn only_layout_for_the_claimed_terminal_waits_then_replays_in_order() {
        let mut claim = Claim::new(Some(("s".into(), "a".into())));
        let theme = Input::Theme(TerminalTheme {
            foreground: "#ffffff".into(),
            background: "#000000".into(),
            cursor: "#ffffff".into(),
            scheme: ThemeScheme::Dark,
            palette: Vec::new(),
        });
        let (first, mut resized) = request("s", "a", resize(80));
        let (second, mut themed) = request("s", "a", theme);
        assert!(claim.admit(first).is_none());
        for bypass in [
            request("other", "a", resize(81)),
            request("s", "b", resize(82)),
            request("s", "a", Input::Paste("typed".into())),
        ] {
            assert!(claim.admit(bypass.0).is_some());
        }
        assert!(claim.admit(second).is_none());
        assert!(claim.next_ready().is_none());
        assert_eq!(
            claim.finish(Ok(())).unwrap(),
            Some(("s".into(), "a".into()))
        );
        assert!(!claim.is_idle());
        let Some(Command::Input(session, block, input, reply)) = claim.next_ready() else {
            panic!("missing first deferred input");
        };
        assert_eq!((session.as_str(), block.as_str()), ("s", "a"));
        assert_eq!(input, resize(80));
        reply.send(Ok(())).unwrap();
        resized.try_recv().unwrap().unwrap();
        let Some(Command::Input(_, _, Input::Theme(_), reply)) = claim.next_ready() else {
            panic!("missing deferred theme");
        };
        reply.send(Ok(())).unwrap();
        themed.try_recv().unwrap().unwrap();
        assert!(claim.is_idle());
        assert!(claim.next_ready().is_none());
        assert!(claim.admit(request("s", "a", resize(90)).0).is_some());
    }

    #[test]
    fn overflow_replies_immediately_and_transport_failure_never_replays() {
        let mut claim = Claim::new(Some(("s".into(), "a".into())));
        let mut receipts = Vec::new();
        for _ in 0..MAX_PENDING_INPUTS {
            let (input, receipt) = request("s", "a", resize(80));
            assert!(claim.admit(input).is_none());
            receipts.push(receipt);
        }
        let (extra, mut overflow) = request("s", "a", resize(81));
        assert!(claim.admit(extra).is_none());
        assert!(matches!(
            overflow.try_recv(),
            Ok(Err(ApiError::Protocol(_)))
        ));
        assert!(matches!(
            claim.finish(Err(ApiError::Closed)),
            Err(ApiError::Closed)
        ));
        assert!(claim.next_ready().is_none());
        drop(claim);
        for mut receipt in receipts {
            assert!(matches!(
                receipt.try_recv(),
                Err(oneshot::error::TryRecvError::Closed)
            ));
        }
    }
}
