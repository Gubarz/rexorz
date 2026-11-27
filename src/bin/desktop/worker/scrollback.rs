use ghostty_vt::{
    Terminal,
    terminal::{CompressionActivity, CompressionMode, CompressionResult},
};
use std::time::Duration;
use tokio::time::Instant;

const IDLE_DELAY: Duration = Duration::from_secs(2);
const STEP_INTERVAL: Duration = Duration::from_millis(16);

#[derive(Default)]
pub(super) struct ScrollbackCompression {
    activity: Option<CompressionActivity>,
    deadline: Option<Instant>,
    unavailable: bool,
}

impl ScrollbackCompression {
    pub(super) fn observe(&mut self, terminal: &Terminal) {
        if self.unavailable {
            return;
        }
        let Ok(activity) = terminal.compression_activity() else {
            self.unavailable = true;
            self.deadline = None;
            return;
        };
        if self.activity.replace(activity) != Some(activity) {
            self.history_accessed();
        }
    }

    pub(super) fn history_accessed(&mut self) {
        if !self.unavailable {
            self.deadline = Some(Instant::now() + IDLE_DELAY);
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub(super) fn step(&mut self, terminal: &mut Terminal) {
        self.deadline = match terminal.compress(CompressionMode::Incremental) {
            Ok(CompressionResult::Pending) => Some(Instant::now() + STEP_INTERVAL),
            Ok(CompressionResult::Complete) => None,
            Ok(CompressionResult::Unsupported) | Err(_) => {
                self.unavailable = true;
                None
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghostty_vt::terminal::{Options, ScrollViewport};

    #[test]
    fn compression_waits_for_idle_and_restarts_only_after_activity() -> anyhow::Result<()> {
        let mut terminal = Terminal::new(Options {
            cols: 80,
            rows: 24,
            ..Default::default()
        })?;
        terminal.vt_write(&b"terminal history\r\n".repeat(2_400));
        let mut compression = ScrollbackCompression::default();
        assert!(compression.deadline().is_none());

        let now = Instant::now();
        compression.observe(&terminal);
        let first = compression.deadline();
        assert!(first.is_some_and(|next| next >= now + IDLE_DELAY));
        compression.observe(&terminal);
        assert_eq!(compression.deadline(), first);

        let bar = terminal.scrollbar()?;
        for _ in 0..100 {
            compression.step(&mut terminal);
            if compression.deadline().is_none() {
                break;
            }
        }
        assert!(compression.deadline().is_none());
        assert_eq!(terminal.scrollbar()?.offset, bar.offset);
        assert_eq!(terminal.scrollbar()?.total, bar.total);
        compression.observe(&terminal);
        assert!(compression.deadline().is_none());

        compression.history_accessed();
        assert_eq!(compression.deadline().is_none(), compression.unavailable);
        compression.deadline = None;

        terminal.scroll_viewport(ScrollViewport::Top);
        compression.observe(&terminal);
        assert_eq!(compression.deadline().is_none(), compression.unavailable);
        Ok(())
    }
}
