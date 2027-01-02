use super::{Command, MAX_PENDING_INPUTS};
use rex_api::{ApiError, Result, connection::Input};
use std::collections::VecDeque;
use tokio::sync::oneshot;

type InputRequest = (String, String, Input, oneshot::Sender<Result<()>>);

/// Only the prefetched terminal's layout must wait for its ownership reply.
pub(super) struct Claim {
    target: Option<(String, String)>,
    waiting: VecDeque<InputRequest>,
}

impl Claim {
    pub(super) fn new(target: Option<(String, String)>) -> Self {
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

    pub(super) fn finish(&mut self, result: Result<()>) -> Result<Option<(String, String)>> {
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
    use super::{
        ApiError, Claim, Command, Input, InputRequest, MAX_PENDING_INPUTS, Result, oneshot,
    };
    use rex_api::connection::{TerminalTheme, ThemeScheme};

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
