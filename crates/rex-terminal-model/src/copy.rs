//! Cursor, selection and search over a stable terminal history.

use crate::{
    search::search_slice,
    selection::{GridPoint, selected_text},
};
use anyhow::{Result, ensure};
use ghostty_vt::{
    Terminal,
    screen::CellWide,
    search::Search,
    selection::Selection,
    terminal::{Point, PointCoordinate, PointSpace},
};
use rex_commands::copy::{CopyCommand, Mode, Motion};

#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
struct Position {
    row: u32,
    col: u16,
}
impl Position {
    fn grid(self) -> Point {
        Point::Screen(PointCoordinate {
            x: self.col,
            y: self.row,
        })
    }
}

#[derive(Clone, Copy)]
struct Visual {
    anchor: Position,
    mode: Mode,
}

/// Positions refer to the screen, including history. The caller must preserve
/// that screen while applying commands, including across search yields.
pub struct CopyView {
    cursor: Position,
    visual: Option<Visual>,
    cols: u16,
    rows: u32,
    height: u32,
    top: u32,
    last_search: Option<CopySearch>,
    last_find: Option<(char, bool, bool)>,
}

struct CopySearch {
    text: String,
    hits: Vec<Position>,
    back: bool,
}

impl CopyView {
    pub fn enter(live: &Terminal) -> Result<Self> {
        let scrollbar = live.scrollbar()?;
        let top = u32::try_from(scrollbar.offset)?;
        let rows = u32::try_from(scrollbar.total)?;
        let height = u32::from(live.rows()?);
        let cols = live.cols()?;
        ensure!(rows > 0 && height > 0 && cols > 0, "terminal has no cells");
        let source = live.grid_ref(Point::Active(PointCoordinate {
            x: live.cursor_x()?,
            y: u32::from(live.cursor_y()?),
        }))?;
        let pos = live.point_from_grid_ref(&source, PointSpace::Screen)?;
        let cursor = pos.filter(|p| (top..top + height).contains(&p.y)).map_or(
            Position { row: top, col: 0 },
            |p| Position { row: p.y, col: p.x },
        );
        Ok(Self {
            cursor,
            visual: None,
            cols,
            rows,
            height,
            top,
            last_search: None,
            last_find: None,
        })
    }

    pub fn top(&self) -> u32 {
        self.top
    }

    pub fn screen_cursor(&self) -> PointCoordinate {
        PointCoordinate {
            x: self.cursor.col,
            y: self.cursor.row,
        }
    }

    /// Columns and total rows, including scrollback.
    pub fn screen_size(&self) -> (u16, u32) {
        (self.cols, self.rows)
    }

    fn ranges(&self) -> Option<(Position, Position, Mode)> {
        let v = self.visual?;
        let (mut a, mut b) = (self.cursor.min(v.anchor), self.cursor.max(v.anchor));
        match v.mode {
            Mode::Line => {
                a.col = 0;
                b.col = self.cols - 1;
            }
            Mode::Block => {
                let ends = (a.col.min(b.col), a.col.max(b.col));
                a.col = ends.0;
                b.col = ends.1;
            }
            Mode::Character => (),
        }
        Some((a, b, v.mode))
    }

    /// Cursor and inclusive selection ranges relative to the copy viewport.
    pub fn overlay(&self) -> (GridPoint, Vec<(GridPoint, GridPoint)>) {
        let cursor = GridPoint {
            row: (self.cursor.row - self.top) as u16,
            col: self.cursor.col,
        };
        let mut selection = Vec::new();
        if let Some((a, b, mode)) = self.ranges() {
            for y in a.row.max(self.top)..=b.row.min(self.top + self.height - 1) {
                let left = if y == a.row || mode == Mode::Block {
                    a.col
                } else {
                    0
                };
                let right = if y == b.row || mode == Mode::Block {
                    b.col
                } else {
                    self.cols - 1
                };
                selection.push((
                    GridPoint {
                        row: (y - self.top) as u16,
                        col: left,
                    },
                    GridPoint {
                        row: (y - self.top) as u16,
                        col: right,
                    },
                ));
            }
        }
        (cursor, selection)
    }

    fn reveal(&mut self, terminal: &Terminal) -> Result<()> {
        self.cursor.row = self.cursor.row.min(self.rows - 1);
        self.cursor.col = self.cursor.col.min(self.cols - 1);
        if self.cursor.col > 0
            && terminal.grid_ref(self.cursor.grid())?.cell()?.wide()? == CellWide::SpacerTail
        {
            self.cursor.col -= 1;
        }
        let top = self
            .top
            .clamp(
                self.cursor.row.saturating_sub(self.height - 1),
                self.cursor.row,
            )
            .min(self.rows.saturating_sub(self.height));
        self.top = top;
        Ok(())
    }

    fn character(&self, terminal: &Terminal, p: Position) -> Result<char> {
        let code = terminal.grid_ref(p.grid())?.cell()?.codepoint()?;
        Ok(if code == 0 {
            ' '
        } else {
            char::from_u32(code).unwrap_or(' ')
        })
    }

    fn step(&self, terminal: &Terminal, p: Position, back: bool) -> Result<Position> {
        let i = u64::from(p.row) * u64::from(self.cols) + u64::from(p.col);
        let max = u64::from(self.rows) * u64::from(self.cols) - 1;
        let mut next = i;
        loop {
            let old = next;
            next = if back {
                next.saturating_sub(1)
            } else {
                (next + 1).min(max)
            };
            if old == next {
                return Ok(p);
            }
            let q = Position {
                row: (next / u64::from(self.cols)) as u32,
                col: (next % u64::from(self.cols)) as u16,
            };
            let wide = terminal.grid_ref(q.grid())?.cell()?.wide()?;
            if !matches!(wide, CellWide::SpacerHead | CellWide::SpacerTail) {
                return Ok(q);
            }
        }
    }

    fn word_class(&self, terminal: &Terminal, p: Position, big: bool) -> Result<u8> {
        let c = self.character(terminal, p)?;
        Ok(if c.is_whitespace() {
            0
        } else if big || c.is_alphanumeric() || c == '_' {
            1
        } else {
            2
        })
    }

    fn word(&self, terminal: &Terminal, motion: Motion) -> Result<Position> {
        let back = matches!(motion, Motion::WordBackward | Motion::BigWordBackward);
        let end = matches!(motion, Motion::WordEnd | Motion::BigWordEnd);
        let big = matches!(
            motion,
            Motion::BigWordForward | Motion::BigWordBackward | Motion::BigWordEnd
        );
        let mut p = self.cursor;
        let mut phase = u8::from(back || end);
        let mut class = self.word_class(terminal, p, big)?;
        loop {
            let next = self.step(terminal, p, back)?;
            if next == p {
                return Ok(p);
            }
            let next_class = self.word_class(terminal, next, big)?;
            // At a physical line break, equally classified characters in two hard lines
            // still belong to separate words. Preserve soft-wrapped words.
            let boundary =
                next.row != p.row && !terminal.grid_ref(p.min(next).grid())?.row()?.is_wrapped()?;
            if phase == 0 && (next_class != class || boundary) {
                phase = 1;
            }
            if phase == 1 && next_class != 0 {
                if !back && !end {
                    return Ok(next);
                }
                phase = 2;
            } else if phase == 2 && (next_class != class || boundary) {
                return Ok(p);
            }
            p = next;
            class = next_class;
        }
    }

    fn line_edge(&self, terminal: &Terminal, row: u32, first: bool) -> Result<u16> {
        for i in 0..self.cols {
            let col = if first { i } else { self.cols - 1 - i };
            if !self
                .character(terminal, Position { row, col })?
                .is_whitespace()
            {
                return Ok(col);
            }
        }
        Ok(0)
    }

    fn blank(&self, terminal: &Terminal, row: u32) -> Result<bool> {
        let col = self.line_edge(terminal, row, true)?;
        Ok(self
            .character(terminal, Position { row, col })?
            .is_whitespace())
    }

    fn matching_bracket(&self, terminal: &Terminal) -> Result<Position> {
        let mut p = self.cursor;
        let (start, end, back) = loop {
            let ch = self.character(terminal, p)?;
            match ch {
                '(' => break (ch, ')', false),
                '[' => break (ch, ']', false),
                '{' => break (ch, '}', false),
                ')' => break (ch, '(', true),
                ']' => break (ch, '[', true),
                '}' => break (ch, '{', true),
                _ if p.col + 1 < self.cols => p.col += 1,
                _ => return Ok(self.cursor),
            }
        };
        let mut depth = 1u64;
        loop {
            let next = self.step(terminal, p, back)?;
            if next == p {
                return Ok(self.cursor);
            }
            p = next;
            let ch = self.character(terminal, p)?;
            if ch == start {
                depth += 1;
            } else if ch == end {
                depth -= 1;
                if depth == 0 {
                    return Ok(p);
                }
            }
        }
    }

    fn motion(&mut self, terminal: &Terminal, motion: Motion, count: u32) -> Result<()> {
        let row = self.cursor.row;
        let half = (self.height / 2).max(1);
        let up = |step: u32| row.saturating_sub(step.saturating_mul(count));
        let down = |step: u32| {
            row.saturating_add(step.saturating_mul(count))
                .min(self.rows - 1)
        };
        match motion {
            Motion::Up => self.cursor.row = up(1),
            Motion::Down => self.cursor.row = down(1),
            Motion::HalfPageUp => self.cursor.row = up(half),
            Motion::HalfPageDown => self.cursor.row = down(half),
            Motion::PageUp => self.cursor.row = up(self.height),
            Motion::PageDown => self.cursor.row = down(self.height),
            Motion::ScreenTop => {
                self.cursor.row = (self.top + count - 1).min(self.top + self.height - 1)
            }
            Motion::ScreenMiddle => self.cursor.row = self.top + self.height / 2,
            Motion::ScreenBottom => {
                self.cursor.row = (self.top + self.height - 1)
                    .saturating_sub(count - 1)
                    .max(self.top)
            }
            Motion::HistoryTop => self.cursor = Position { row: 0, col: 0 },
            Motion::HistoryBottom => {
                self.cursor = Position {
                    row: self.rows - 1,
                    col: 0,
                }
            }
            Motion::LineStart => self.cursor.col = 0,
            Motion::MatchingBracket => self.cursor = self.matching_bracket(terminal)?,
            Motion::LineEnd => self.cursor.col = self.line_edge(terminal, row, false)?,
            Motion::LineFirstNonBlank => self.cursor.col = self.line_edge(terminal, row, true)?,
            Motion::Left | Motion::Right => {
                for _ in 0..count {
                    let next = self.step(terminal, self.cursor, motion == Motion::Left)?;
                    if next.row != row || next == self.cursor {
                        break;
                    }
                    self.cursor = next;
                }
            }
            Motion::WordForward
            | Motion::WordBackward
            | Motion::WordEnd
            | Motion::BigWordForward
            | Motion::BigWordBackward
            | Motion::BigWordEnd => {
                for _ in 0..count {
                    let next = self.word(terminal, motion)?;
                    if next == self.cursor {
                        break;
                    }
                    self.cursor = next;
                }
            }
            Motion::ParagraphForward | Motion::ParagraphBackward => {
                let back = motion == Motion::ParagraphBackward;
                for _ in 0..count {
                    let mut saw_text = !self.blank(terminal, self.cursor.row)?;
                    loop {
                        let r = self.cursor.row;
                        let next = if back {
                            r.saturating_sub(1)
                        } else {
                            (r + 1).min(self.rows - 1)
                        };
                        if r == next {
                            return self.reveal(terminal);
                        }
                        self.cursor = Position { row: next, col: 0 };
                        let blank = self.blank(terminal, next)?;
                        if blank && saw_text {
                            break;
                        }
                        saw_text |= !blank;
                    }
                }
            }
            Motion::Unknown => (),
        }
        self.reveal(terminal)
    }

    fn find(
        &mut self,
        terminal: &Terminal,
        ch: char,
        back: bool,
        till: bool,
        count: u32,
        repeat: bool,
    ) -> Result<()> {
        let mut p = self.cursor;
        if repeat && till {
            p = self.step(terminal, p, back)?;
        }
        let mut n = 0;
        loop {
            let next = self.step(terminal, p, back)?;
            if next == p || next.row != self.cursor.row {
                break;
            }
            if self.character(terminal, next)? == ch {
                n += 1;
                if n == count {
                    self.cursor = if till { p } else { next };
                    break;
                }
            }
            p = next;
        }
        self.reveal(terminal)
    }

    async fn search(
        &mut self,
        terminal: &Terminal,
        text: String,
        back: bool,
        count: u32,
    ) -> Result<()> {
        if text.is_empty() {
            return self.search_again(terminal, false, count);
        }
        // Copy Mode freezes the view before live output can change these positions.
        if let Some(last) = &mut self.last_search
            && last.text == text
        {
            last.back = back;
        } else {
            let mut search = Search::new(terminal)?;
            search.set_needle(terminal, Some(&text))?;
            search.feed(terminal)?;
            while !search_slice(&mut search, terminal)? {
                tokio::task::yield_now().await;
            }
            let matches = search.matches(terminal)?;
            let mut hits = Vec::with_capacity(matches.len());
            // Ghostty returns newest first. Keep screen order for partition_point.
            for (index, chunk) in matches.rchunks(1024).enumerate() {
                if index > 0 {
                    tokio::task::yield_now().await;
                }
                for matched in chunk.iter().rev() {
                    if let Some(p) =
                        terminal.point_from_grid_ref(&matched.start(), PointSpace::Screen)?
                    {
                        hits.push(Position { row: p.y, col: p.x });
                    }
                }
            }
            self.last_search = Some(CopySearch { text, hits, back });
        }
        self.search_again(terminal, false, count)
    }

    fn search_again(&mut self, terminal: &Terminal, opposite: bool, count: u32) -> Result<()> {
        if let Some(CopySearch { hits, back, .. }) = &self.last_search
            && !hits.is_empty()
        {
            let n = hits.len();
            let k = count as usize % n;
            let i = if *back ^ opposite {
                (hits.partition_point(|p| *p < self.cursor) + n - k) % n
            } else {
                (hits.partition_point(|p| *p <= self.cursor) + k + n - 1) % n
            };
            self.cursor = hits[i];
        }
        self.reveal(terminal)
    }

    /// Returns text for a yank. The owner handles entering and leaving copy mode.
    pub async fn apply(
        &mut self,
        terminal: &Terminal,
        command: CopyCommand,
        count: u32,
    ) -> Result<Option<String>> {
        let count = count.clamp(1, 9999);
        match command {
            CopyCommand::Enter | CopyCommand::Exit => (),
            CopyCommand::Move { motion, extend } => {
                let anchor = self.cursor;
                self.motion(terminal, motion, count)?;
                if extend && self.visual.is_none() && self.cursor != anchor {
                    self.visual = Some(Visual {
                        anchor,
                        mode: Mode::Character,
                    });
                }
            }
            CopyCommand::SwapEnds => {
                if let Some(v) = &mut self.visual {
                    std::mem::swap(&mut v.anchor, &mut self.cursor);
                    self.reveal(terminal)?;
                }
            }
            CopyCommand::Select(mode) => {
                self.visual = if self.visual.is_some_and(|v| v.mode == mode) {
                    None
                } else {
                    Some(Visual {
                        anchor: self.visual.map_or(self.cursor, |v| v.anchor),
                        mode,
                    })
                };
            }
            CopyCommand::Find { ch, backward, till } => {
                if let Some(ch) = ch {
                    self.last_find = Some((ch, backward, till));
                    self.find(terminal, ch, backward, till, count, false)?;
                }
            }
            CopyCommand::FindAgain { opposite } => {
                if let Some((ch, back, till)) = self.last_find {
                    self.find(terminal, ch, back ^ opposite, till, count, true)?;
                }
            }
            CopyCommand::Search { text, backward } => {
                self.search(terminal, text, backward, count).await?
            }
            CopyCommand::SearchAgain { opposite } => {
                self.search_again(terminal, opposite, count)?
            }
            CopyCommand::CopyToLineEnd | CopyCommand::Yank => {
                let (a, b, mode) = if matches!(command, CopyCommand::CopyToLineEnd) {
                    (
                        self.cursor,
                        Position {
                            row: self.cursor.row,
                            col: self.cols - 1,
                        },
                        Mode::Character,
                    )
                } else {
                    self.ranges()
                        .unwrap_or((self.cursor, self.cursor, Mode::Character))
                };
                let selection = Selection::new(
                    terminal.grid_ref(a.grid())?,
                    terminal.grid_ref(b.grid())?,
                    mode == Mode::Block,
                );
                return Ok(Some(selected_text(terminal, &selection)?));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::{CopyView, Position};
    use crate::selection::GridPoint;
    use anyhow::Result;
    use ghostty_vt::{
        Terminal,
        terminal::{Options, ScrollViewport},
    };
    use rex_commands::copy::{CopyCommand, Mode, Motion};
    use std::task::{Context, Waker};

    fn fixture(cols: u16, rows: u16, text: &str) -> Result<Terminal> {
        let mut terminal = Terminal::new(Options {
            cols,
            rows,
            ..Default::default()
        })?;
        terminal.vt_write(text.as_bytes());
        Ok(terminal)
    }

    #[test]
    fn bracket_motion_crosses_rows_and_leaves_an_unmatched_cursor_in_place() -> Result<()> {
        let term = fixture(20, 4, "fn (a, (b),\r\n界) [")?;
        let mut view = CopyView::enter(&term)?;
        view.motion(&term, Motion::HistoryTop, 1)?;
        view.motion(&term, Motion::MatchingBracket, 1)?;
        assert_eq!(view.cursor, Position { row: 1, col: 2 });
        view.motion(&term, Motion::MatchingBracket, 1)?;
        assert_eq!(view.cursor, Position { row: 0, col: 3 });
        view.cursor = Position { row: 1, col: 4 };
        view.motion(&term, Motion::MatchingBracket, 1)?;
        assert_eq!(view.cursor, Position { row: 1, col: 4 });
        Ok(())
    }

    #[tokio::test]
    async fn character_line_and_block_yanks_preserve_the_original_viewport() -> Result<()> {
        let mut live = fixture(15, 3, "one\r\nabcde\r\nxyz12\r\nlast\r\nnow")?;
        live.scroll_viewport(ScrollViewport::Top);
        let saved = live.scrollbar()?.offset;
        let mut view = CopyView::enter(&live)?;
        view.motion(&live, Motion::HistoryTop, 1)?;
        view.motion(&live, Motion::Down, 1)?;
        view.apply(&live, CopyCommand::Select(Mode::Block), 1)
            .await?;
        view.motion(&live, Motion::Right, 2)?;
        view.motion(&live, Motion::Down, 1)?;
        assert_eq!(
            view.apply(&live, CopyCommand::Yank, 1).await?.unwrap(),
            "abc\nxyz"
        );
        view.apply(&live, CopyCommand::SwapEnds, 1).await?;
        assert_eq!(view.cursor, Position { row: 1, col: 0 });
        view.apply(&live, CopyCommand::Select(Mode::Line), 1)
            .await?;
        let text = view.apply(&live, CopyCommand::Yank, 1).await?.unwrap();
        assert_eq!(text.trim_end_matches('\n'), "abcde\nxyz12");
        assert_eq!(live.scrollbar()?.offset, saved);
        view.motion(&live, Motion::HistoryBottom, 1)?;
        assert_eq!(live.scrollbar()?.offset, saved);
        Ok(())
    }

    #[tokio::test]
    async fn word_character_and_text_search_use_ghostty_screen_coordinates() -> Result<()> {
        let term = fixture(24, 3, "one two.界x\r\nblank\r\none other\r\ndone")?;
        let mut view = CopyView::enter(&term)?;
        view.motion(&term, Motion::HistoryTop, 1)?;
        view.motion(&term, Motion::WordForward, 1)?;
        assert_eq!(view.cursor.col, 4);
        view.motion(&term, Motion::WordEnd, 1)?;
        assert_eq!(view.cursor.col, 6);
        view.apply(
            &term,
            CopyCommand::Find {
                ch: Some('界'),
                backward: false,
                till: true,
            },
            1,
        )
        .await?;
        assert_eq!(view.cursor.col, 7);
        view.motion(&term, Motion::Right, 1)?;
        assert_eq!(view.cursor.col, 8);
        view.motion(&term, Motion::Right, 1)?;
        assert_eq!(view.cursor.col, 10);
        view.search(&term, "one".into(), false, 1).await?;
        assert_eq!(view.cursor, Position { row: 2, col: 0 });
        view.search_again(&term, true, 1)?;
        assert_eq!(view.cursor, Position { row: 0, col: 0 });
        view.apply(&term, CopyCommand::Select(Mode::Character), 1)
            .await?;
        view.motion(&term, Motion::WordEnd, 1)?;
        assert_eq!(
            view.apply(&term, CopyCommand::Yank, 1).await?.unwrap(),
            "one"
        );
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_search_preserves_the_cursor_and_completed_hits_are_sorted() -> Result<()> {
        let term = fixture(24, 3, &format!("{}tail", "word word\r\n".repeat(1_200)))?;
        let mut view = CopyView::enter(&term)?;
        view.motion(&term, Motion::HistoryTop, 1)?;
        view.search(&term, "tail".into(), false, 1).await?;
        let before = view.cursor;
        {
            let search = std::pin::pin!(view.search(&term, "word".into(), true, 1));
            assert!(
                search
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }
        assert_eq!(view.cursor, before);
        assert_eq!(view.last_search.as_ref().unwrap().text, "tail");
        view.search(&term, "word".into(), true, 1).await?;
        let hits = &view.last_search.as_ref().unwrap().hits;
        assert_eq!(hits.len(), 2_400);
        assert!(hits.is_sorted());
        assert_eq!(view.cursor, Position { row: 1_199, col: 5 });
        Ok(())
    }

    #[tokio::test]
    async fn overlay_clips_to_the_copy_viewport_without_scrolling_the_live_terminal() -> Result<()>
    {
        let term = fixture(8, 2, "alpha\r\nbeta\r\ngamma\r\ndelta")?;
        let mut view = CopyView::enter(&term)?;
        view.motion(&term, Motion::HistoryTop, 1)?;
        view.motion(&term, Motion::Right, 1)?;
        view.apply(&term, CopyCommand::Select(Mode::Block), 1)
            .await?;
        view.motion(&term, Motion::Down, 2)?;
        view.motion(&term, Motion::Right, 2)?;
        let (cursor, rows) = view.overlay();
        assert_eq!(view.top(), 1);
        assert_eq!(cursor, GridPoint { row: 1, col: 3 });
        let point = |row, col| GridPoint { row, col };
        assert_eq!(
            rows,
            [(point(0, 1), point(0, 3)), (point(1, 1), point(1, 3))]
        );
        assert!(term.is_viewport_active()?);
        Ok(())
    }
}
