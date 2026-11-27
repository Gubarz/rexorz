use std::time::Duration;
use tokio::time::Instant;

const FRAME_INTERVAL: Duration = Duration::from_millis(4);
const SYNC_OUTPUT_TIMEOUT: Duration = Duration::from_secs(1);

pub(super) struct FrameSchedule {
    next_frame: Instant,
    hold_until: Option<Instant>,
    display_pending: bool,
    capture_at_begin: bool,
}

#[derive(Clone, Copy, Default)]
pub(super) struct FrameDemand {
    pub(super) visible: bool,
    pub(super) slot_available: bool,
    pub(super) redraw: bool,
    pub(super) copy_mode: bool,
    pub(super) completed: bool,
    pub(super) animation_due: Option<Instant>,
    pub(super) resize_due: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FrameWake {
    Idle,
    WaitForSlot,
    DrawAt(Instant),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum FrameDraw {
    Completed,
    Current { expire_hold: bool },
}

impl FrameSchedule {
    pub(super) fn new(next_frame: Instant, now: Instant, synchronized: bool) -> Self {
        Self {
            next_frame,
            hold_until: synchronized.then_some(now + SYNC_OUTPUT_TIMEOUT),
            display_pending: false,
            capture_at_begin: false,
        }
    }

    pub(super) fn next_frame(&self) -> Instant {
        self.next_frame
    }

    pub(super) fn before_chunk(
        &mut self,
        dirty: bool,
        can_capture: bool,
        completed: bool,
        slot_open_at: Option<Instant>,
    ) {
        self.display_pending = dirty && self.hold_until.is_none();
        self.capture_at_begin =
            can_capture && (!completed || slot_open_at.is_some_and(|now| now >= self.next_frame));
    }

    pub(super) fn hold_changed(&mut self, held: bool, now: Instant) -> bool {
        if !held {
            self.display_pending = true;
            self.hold_until = None;
            return false;
        }

        let capture = self.display_pending && self.capture_at_begin;
        if capture {
            self.capture_at_begin = false;
        }
        self.display_pending = false;
        self.hold_until = Some(now + SYNC_OUTPUT_TIMEOUT);
        capture
    }

    pub(super) fn end_chunk(&mut self, synchronized: bool) {
        if !synchronized {
            self.hold_until = None;
        }
    }

    pub(super) fn wake(&self, demand: FrameDemand) -> FrameWake {
        if !demand.visible {
            return FrameWake::Idle;
        }
        let mut due = if demand.redraw {
            self.next_frame
        } else if !demand.copy_mode
            && let Some(animation) = demand.animation_due
        {
            self.next_frame.max(animation)
        } else {
            return FrameWake::Idle;
        };
        if !demand.slot_available {
            return FrameWake::WaitForSlot;
        }
        if let Some(resize) = demand.resize_due {
            due = due.max(resize);
        }
        if !demand.copy_mode
            && !demand.completed
            && let Some(hold) = self.hold_until
        {
            due = due.max(hold);
        }
        FrameWake::DrawAt(due)
    }

    pub(super) fn begin_draw(&mut self, now: Instant, copy_mode: bool) -> FrameDraw {
        self.next_frame = now + FRAME_INTERVAL;
        if copy_mode {
            return FrameDraw::Current { expire_hold: false };
        }
        if self.hold_until.is_some_and(|hold| now < hold) {
            return FrameDraw::Completed;
        }
        FrameDraw::Current {
            expire_hold: self.hold_until.take().is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redraw() -> FrameDemand {
        FrameDemand {
            visible: true,
            slot_available: true,
            redraw: true,
            ..FrameDemand::default()
        }
    }

    #[test]
    fn captures_the_finished_redraw_before_the_next_hold_in_the_same_chunk() {
        let now = Instant::now();
        let mut schedule = FrameSchedule::new(now, now, true);
        schedule.before_chunk(true, true, false, Some(now));
        assert!(!schedule.hold_changed(false, now));
        assert!(schedule.hold_changed(true, now));
        assert!(!schedule.hold_changed(false, now));
        assert!(!schedule.hold_changed(true, now));

        let demand = FrameDemand {
            completed: true,
            ..redraw()
        };
        assert_eq!(schedule.wake(demand), FrameWake::DrawAt(now));
        assert_eq!(schedule.begin_draw(now, false), FrameDraw::Completed);
    }

    #[test]
    fn a_hold_expires_at_its_deadline_and_resize_can_clear_it_early() {
        let now = Instant::now();
        let expiry = now + SYNC_OUTPUT_TIMEOUT;
        let mut schedule = FrameSchedule::new(now, now, true);
        assert_eq!(schedule.wake(redraw()), FrameWake::DrawAt(expiry));
        assert_eq!(
            schedule.begin_draw(expiry, false),
            FrameDraw::Current { expire_hold: true }
        );
        assert_eq!(
            schedule.wake(redraw()),
            FrameWake::DrawAt(expiry + FRAME_INTERVAL)
        );
        schedule.hold_changed(true, expiry);
        schedule.end_chunk(false);
        assert_eq!(
            schedule.begin_draw(expiry + FRAME_INTERVAL, false),
            FrameDraw::Current { expire_hold: false }
        );
    }

    #[test]
    fn a_full_slot_keeps_the_completed_frame_until_a_draw_can_run() {
        let now = Instant::now();
        let mut schedule = FrameSchedule::new(now, now, false);
        assert_eq!(schedule.wake(redraw()), FrameWake::DrawAt(now));
        assert_eq!(
            schedule.begin_draw(now, false),
            FrameDraw::Current { expire_hold: false }
        );

        schedule.before_chunk(true, true, false, None);
        assert!(schedule.hold_changed(true, now));
        schedule.before_chunk(true, true, true, None);
        schedule.hold_changed(false, now);
        assert!(!schedule.hold_changed(true, now));
        assert_eq!(
            schedule.wake(FrameDemand {
                completed: true,
                slot_available: false,
                ..redraw()
            }),
            FrameWake::WaitForSlot
        );
        let next = now + FRAME_INTERVAL;
        assert_eq!(
            schedule.wake(FrameDemand {
                completed: true,
                ..redraw()
            }),
            FrameWake::DrawAt(next)
        );
        assert_eq!(schedule.begin_draw(next, false), FrameDraw::Completed);
    }
}
