//! Viewport coordinates and Ghostty text selections.

use crate::TerminalMirror;
use anyhow::{Context, Result};
use ghostty_vt::{
    Terminal,
    screen::{GridRef, Screen, TrackedGridRef},
    selection::{FormatOptions, SelectLineOptions, SelectWordBetweenOptions, Selection},
    terminal::{Point, PointCoordinate, PointSpace},
};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GridPoint {
    pub row: u16,
    pub col: u16,
}

#[derive(Clone, Copy)]
pub enum MouseSelectionUnit {
    Word,
    Line,
    Rectangle,
}

pub fn selected_text(term: &Terminal, selection: &Selection<'_>) -> Result<String> {
    let opts = FormatOptions::new()
        .with_selection(selection)
        .with_unwrap(true)
        .with_trim(true);
    let bytes = term.format_selection_alloc(opts)?;
    match bytes {
        Some(bytes) => Ok(std::str::from_utf8(&bytes)?.to_owned()),
        None => Ok(String::new()),
    }
}

pub fn select_all(term: &Terminal) -> Result<()> {
    let range = term.select_all()?;
    term.set_selection(range.as_ref())?;
    Ok(())
}

pub fn copy_selected(term: &Terminal) -> Result<Option<String>> {
    term.selection()?
        .map(|r| selected_text(term, &r))
        .transpose()
}

const SELECTION_SCROLL_INTERVAL: Duration = Duration::from_millis(40);

pub struct MouseSelection {
    anchor: TrackedGridRef,
    screen: Screen,
    unit: Option<MouseSelectionUnit>,
    end: GridPoint,
    direction: isize,
    scroll_at: Option<Instant>,
}

impl MouseSelection {
    pub fn new(
        term: &Terminal,
        start: GridPoint,
        unit: Option<MouseSelectionUnit>,
    ) -> Result<Self> {
        let drag = Self {
            anchor: term.track_grid_ref(Self::viewport_point(term, start)?)?,
            screen: term.active_screen()?,
            unit,
            end: start,
            direction: 0,
            scroll_at: None,
        };
        drag.update(term)?;
        Ok(drag)
    }

    /// Returns false when the drag anchor no longer belongs to the active screen.
    pub fn move_to(&mut self, term: &Terminal, end: GridPoint, direction: isize) -> Result<bool> {
        if self.screen != term.active_screen()? || !self.anchor.has_value() {
            return Ok(false);
        }
        self.end = end;
        self.direction = direction;
        self.scroll_at = (direction != 0).then(|| {
            self.scroll_at
                .unwrap_or_else(|| Instant::now() + SELECTION_SCROLL_INTERVAL)
        });
        self.update(term)?;
        Ok(true)
    }

    pub fn scroll_at(&self) -> Option<Instant> {
        self.scroll_at
    }

    fn viewport_point(term: &Terminal, cell: GridPoint) -> Result<Point> {
        Ok(Point::Viewport(PointCoordinate {
            x: cell.col.min(term.cols()?.saturating_sub(1)),
            y: u32::from(cell.row.min(term.rows()?.saturating_sub(1))),
        }))
    }

    fn update(&self, term: &Terminal) -> Result<()> {
        if self.screen != term.active_screen()? {
            return Ok(());
        }
        let Some(anchor) = self.anchor.snapshot(term)? else {
            return Ok(());
        };
        let end = term.grid_ref(Self::viewport_point(term, self.end)?)?;
        let coordinate = |cell| term.point_from_grid_ref(cell, PointSpace::Screen);
        let (Some(a), Some(b)) = (coordinate(&anchor)?, coordinate(&end)?) else {
            return Ok(());
        };
        let (a, b) = ((a.y, a.x), (b.y, b.x));
        let (start, end) = if a <= b { (anchor, end) } else { (end, anchor) };
        let range = if matches!(self.unit, Some(MouseSelectionUnit::Rectangle)) {
            if a == b {
                None
            } else {
                let point = |x, y| term.grid_ref(Point::Screen(PointCoordinate { x, y }));
                Some(Selection::new(
                    point(a.1.min(b.1), a.0.min(b.0))?,
                    point(a.1.max(b.1), a.0.max(b.0))?,
                    true,
                ))
            }
        } else if let Some(unit) = self.unit {
            let select = |cell: &GridRef<'_>, towards: &GridRef<'_>| {
                if matches!(unit, MouseSelectionUnit::Word) {
                    term.select_word_between(SelectWordBetweenOptions::new(
                        cell.clone(),
                        towards.clone(),
                    ))
                } else {
                    term.select_line(SelectLineOptions::new(cell.clone()))
                }
            };
            let first = select(&start, &end)?;
            if a == b {
                first
            } else {
                match (first, select(&end, &start)?) {
                    (Some(a), Some(b)) => Some(Selection::new(a.start(), b.end(), false)),
                    (a, b) => a.or(b),
                }
            }
        } else {
            (a != b).then(|| Selection::new(start, end, false))
        };
        term.set_selection(range.as_ref())?;
        Ok(())
    }

    pub fn scroll(&mut self, mirror: &mut TerminalMirror) -> Result<bool> {
        let term = mirror
            .terminal()
            .context("terminal missing after snapshot")?;
        let bar = term.scrollbar()?;
        let can_scroll = self.screen == Screen::Primary
            && term.active_screen()? == self.screen
            && self.anchor.has_value()
            && if self.direction < 0 {
                bar.offset > 0
            } else {
                bar.offset + bar.len < bar.total
            };
        if !can_scroll {
            self.scroll_at = None;
            return Ok(false);
        }
        self.end.row = if self.direction < 0 {
            0
        } else {
            term.rows()?.saturating_sub(1)
        };
        mirror.scroll_rows(self.direction);
        self.update(
            mirror
                .terminal()
                .context("terminal missing after scrolling")?,
        )?;
        self.scroll_at = Some(Instant::now() + SELECTION_SCROLL_INTERVAL);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::{GridPoint, MouseSelection, MouseSelectionUnit, copy_selected, select_all};
    use anyhow::Result;
    use ghostty_vt::{Terminal, terminal::Options};

    #[test]
    fn rectangular_drag_orders_rows_and_columns_independently() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 10,
            rows: 4,
            ..Default::default()
        })?;
        term.vt_write(b"LabcR\r\nLdefR\r\nLghiR");
        for (row, col) in [(0, 1), (0, 3), (2, 1), (2, 3)] {
            let mut drag = MouseSelection::new(
                &term,
                GridPoint { row, col },
                Some(MouseSelectionUnit::Rectangle),
            )?;
            assert!(term.selection()?.is_none());
            let end = GridPoint {
                row: 2 - row,
                col: 4 - col,
            };
            assert!(drag.move_to(&term, end, 0)?);
            assert_eq!(copy_selected(&term)?.as_deref(), Some("abc\ndef\nghi"));
        }
        Ok(())
    }

    #[test]
    fn select_all_reads_history_and_unwraps_wide_and_combining_text() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 5,
            rows: 2,
            ..Default::default()
        })?;
        term.vt_write("one\r\na界e\u{301}xyz\r\nend".as_bytes());
        select_all(&term)?;
        assert_eq!(
            copy_selected(&term)?.unwrap().trim_end_matches('\n'),
            "one\na界e\u{301}xyz\nend"
        );
        Ok(())
    }
}
