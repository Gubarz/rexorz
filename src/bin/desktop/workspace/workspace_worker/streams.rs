use super::{Command, acknowledge};
use anyhow::Result;
use futures_util::future::Either;
use rex_api::{ApiError, Result as ApiResult, connection::TerminalData, workspace::Workspace};
use std::collections::{HashMap, VecDeque};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
};

type Key = (String, String);
pub(super) type DataReply = oneshot::Sender<ApiResult<Delivery>>;

pub(super) struct Opened {
    key: Key,
    reply: DataReply,
    result: ApiResult<Box<TerminalData>>,
    prefetched: bool,
}

pub(super) struct Delivery {
    data: Option<TerminalData>,
    release: Option<Key>,
    actor: mpsc::WeakUnboundedSender<Command>,
}

impl Delivery {
    pub(super) fn into_data(mut self) -> ApiResult<TerminalData> {
        self.data
            .take()
            .ok_or_else(|| ApiError::Protocol("terminal stream already received".into()))
    }
}

impl Drop for Delivery {
    fn drop(&mut self) {
        // A pane may close after a send succeeds and before it picks up the reply.
        if let Some(data) = self.data.take()
            && let Some(sender) = self.actor.upgrade()
        {
            let command = match self.release.take() {
                Some(target) => Command::Release {
                    target,
                    abandoned: Some(Box::new(data)),
                    reply: None,
                },
                None => Command::CloseData(Box::new(data)),
            };
            let _ = sender.send(command);
        }
    }
}

#[derive(Default)]
pub(super) struct Streams {
    // Rex allows one live data socket per viewer and block. Even an empty queue
    // reserves its key until the open fails or the current pane releases it.
    waiting: HashMap<Key, VecDeque<DataReply>>,
    prefetched: Option<Preopened>,
    pub(super) openings: JoinSet<Opened>,
}

impl Streams {
    pub(super) fn prefetch(&mut self, workspace: &mut Workspace, pinned_tab: Option<&str>) {
        self.prefetched = Preopened::start(workspace, pinned_tab);
    }

    pub(super) fn prefetched_key(&self) -> Option<&Key> {
        self.prefetched.as_ref().map(|pane| &pane.key)
    }

    pub(super) fn reserves(&self, key: &Key) -> bool {
        self.waiting.contains_key(key) || self.prefetched_key() == Some(key)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.prefetched.is_none()
    }

    pub(super) async fn release_prefetch(&mut self, workspace: &mut Workspace) -> Result<()> {
        if let Some(mut pane) = self.prefetched.take() {
            if let Some(mut data) = pane.unused_data() {
                let _ = data.close().await;
            }
            workspace.release_terminal(&pane.key.0, &pane.key.1).await?;
        }
        Ok(())
    }

    // Only a new reservation can start opening immediately.
    fn enqueue(&mut self, key: &Key, reply: DataReply) -> bool {
        if let Some(waiting) = self.waiting.get_mut(key) {
            waiting.retain(|request| !request.is_closed());
            waiting.push_back(reply);
            false
        } else {
            self.waiting.insert(key.clone(), VecDeque::from([reply]));
            true
        }
    }

    fn next_waiter(&mut self, key: &Key, prefetched: bool) -> Option<DataReply> {
        let waiting = self.waiting.get_mut(key)?;
        while let Some(reply) = waiting.pop_front() {
            // A prefetch is already in flight. Deliver even to a cancelled caller
            // so Delivery::drop closes its socket and releases the reservation.
            if prefetched || !reply.is_closed() {
                return Some(reply);
            }
        }
        self.waiting.remove(key);
        None
    }

    pub(super) fn open(
        &mut self,
        workspace: &mut Workspace,
        key: Key,
        reply: DataReply,
    ) -> Result<()> {
        if self.enqueue(&key, reply) {
            let pending = Preopened::take_for(&mut self.prefetched, &key);
            self.open_next(workspace, key, pending)?;
        }
        Ok(())
    }

    fn open_next(
        &mut self,
        workspace: &mut Workspace,
        key: Key,
        mut pending: Option<Preopened>,
    ) -> Result<()> {
        let prefetched = pending.is_some();
        while let Some(reply) = self.next_waiter(&key, prefetched) {
            let request = if let Some(pane) = pending.take() {
                Either::Left(pane.finish())
            } else {
                match workspace.begin_open_terminal(&key.0, &key.1) {
                    Ok(request) => Either::Right(request),
                    Err(error) => {
                        acknowledge(reply, Err(error))?;
                        continue;
                    }
                }
            };
            self.openings.spawn(async move {
                Opened {
                    key,
                    reply,
                    result: request.await.map(Box::new),
                    prefetched,
                }
            });
            break;
        }
        Ok(())
    }

    pub(super) async fn opened(
        &mut self,
        workspace: &mut Workspace,
        actor: &mpsc::WeakUnboundedSender<Command>,
        opened: Opened,
    ) -> Result<()> {
        let Opened {
            key,
            reply,
            result,
            prefetched,
        } = opened;
        match result {
            Ok(data) => acknowledge(
                reply,
                Ok(Delivery {
                    data: Some(*data),
                    release: Some(key),
                    actor: actor.clone(),
                }),
            ),
            Err(error) => {
                if prefetched {
                    workspace.release_terminal(&key.0, &key.1).await?;
                }
                acknowledge(reply, Err(error))?;
                self.open_next(workspace, key, None)
            }
        }
    }

    pub(super) async fn replace(
        &self,
        workspace: &mut Workspace,
        actor: &mpsc::WeakUnboundedSender<Command>,
        key: Key,
        reply: DataReply,
    ) -> Result<()> {
        if reply.is_closed() {
            return Ok(());
        }
        if !self.waiting.contains_key(&key) {
            let _ = reply.send(Err(ApiError::Protocol(
                "pane no longer owns its data stream".into(),
            )));
            return Ok(());
        }
        let replacement = workspace
            .open_terminal(&key.0, &key.1)
            .await
            .map(|data| Delivery {
                data: Some(data),
                release: None,
                actor: actor.clone(),
            });
        acknowledge(reply, replacement)
    }

    pub(super) async fn release(
        &mut self,
        workspace: &mut Workspace,
        key: Key,
        abandoned: Option<Box<TerminalData>>,
        reply: Option<oneshot::Sender<ApiResult<()>>>,
    ) -> Result<()> {
        if let Some(mut data) = abandoned {
            let _ = data.close().await;
        }
        if !self.waiting.contains_key(&key) {
            if let Some(reply) = reply {
                let _ = reply.send(Ok(()));
            }
            return Ok(());
        }
        let released = workspace.release_terminal(&key.0, &key.1).await;
        if let Some(reply) = reply {
            acknowledge(reply, released)?;
        } else {
            released?;
        }
        self.open_next(workspace, key, None)
    }
}

struct Preopened {
    key: Key,
    task: oneshot::Receiver<ApiResult<TerminalData>>,
}

impl Preopened {
    fn start(workspace: &mut Workspace, pinned_tab: Option<&str>) -> Option<Self> {
        let view = workspace.state().view.as_ref()?;
        let id = pinned_tab.or(view.active_window_id.as_deref())?;
        let tab = view.windows.iter().find(|tab| tab.window_id == id)?;
        let key = (view.session_id.clone(), tab.focused_block_id.clone()?);
        let request = workspace.begin_open_terminal(&key.0, &key.1).ok()?;
        let (ready, task) = oneshot::channel();
        tokio::spawn(async move {
            if let Err(Ok(mut data)) = ready.send(request.await) {
                let _ = data.close().await;
            }
        });
        Some(Self { key, task })
    }

    fn take_for(pending: &mut Option<Self>, key: &Key) -> Option<Self> {
        if pending.as_ref().is_some_and(|pane| &pane.key == key) {
            pending.take()
        } else {
            None
        }
    }

    fn unused_data(&mut self) -> Option<TerminalData> {
        self.task.close();
        self.task.try_recv().ok().and_then(ApiResult::ok)
    }

    async fn finish(mut self) -> ApiResult<TerminalData> {
        (&mut self.task).await?
    }
}

impl Drop for Preopened {
    fn drop(&mut self) {
        if let Some(mut data) = self.unused_data() {
            tokio::spawn(async move {
                let _ = data.close().await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Preopened, Streams};
    use rex_api::ApiError;
    use tokio::sync::oneshot;

    #[test]
    fn an_empty_queue_still_reserves_the_stream() {
        let mut streams = Streams::default();
        let key = ("session".into(), "block".into());
        let (first, _owner) = oneshot::channel();
        assert!(streams.enqueue(&key, first));
        let _opening = streams.next_waiter(&key, false).unwrap();
        assert!(streams.reserves(&key));
        assert!(!streams.is_empty());

        let (reopen, _pane) = oneshot::channel();
        assert!(!streams.enqueue(&key, reopen));
        let (other, _sibling) = oneshot::channel();
        assert!(streams.enqueue(&("other-session".into(), "block".into()), other));
    }

    #[test]
    fn advancing_skips_cancelled_waiters_in_fifo_order() {
        let mut streams = Streams::default();
        let key = ("session".into(), "block".into());
        let (first, mut a) = oneshot::channel();
        let (middle, b) = oneshot::channel();
        let (last, mut c) = oneshot::channel();
        assert!(streams.enqueue(&key, first));
        assert!(!streams.enqueue(&key, middle));
        assert!(!streams.enqueue(&key, last));
        drop(b);

        let next = streams.next_waiter(&key, false).unwrap();
        assert!(next.send(Err(ApiError::Closed)).is_ok());
        assert!(matches!(a.try_recv(), Ok(Err(ApiError::Closed))));
        let next = streams.next_waiter(&key, false).unwrap();
        assert!(next.send(Err(ApiError::Closed)).is_ok());
        assert!(matches!(c.try_recv(), Ok(Err(ApiError::Closed))));
        assert!(streams.next_waiter(&key, false).is_none());
        assert!(streams.is_empty());
    }

    #[test]
    fn cancellation_after_prefetch_still_consumes_the_in_flight_socket() {
        let mut streams = Streams::default();
        let key = ("session".into(), "block".into());
        let (reply, pane) = oneshot::channel();
        assert!(streams.enqueue(&key, reply));
        drop(pane);

        let abandoned = streams.next_waiter(&key, true).unwrap();
        assert!(abandoned.is_closed());
        assert!(streams.reserves(&key));
    }

    #[tokio::test]
    async fn another_pane_does_not_consume_the_focused_prefetch() {
        let (ready, task) = oneshot::channel();
        let focused = ("session".into(), "focused".into());
        let other = ("session".into(), "other".into());
        let mut pending = Some(Preopened {
            key: focused.clone(),
            task,
        });
        assert!(Preopened::take_for(&mut pending, &other).is_none());
        assert!(!ready.is_closed());
        assert!(Preopened::take_for(&mut pending, &focused).is_some());
        assert!(ready.is_closed());
    }
}
