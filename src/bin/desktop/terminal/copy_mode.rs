//! Keyboard navigation over a stable terminal history while live output continues.
use crate::terminal::grid::{GridFrame, GridPoint, GridRenderer, hyperlink_at};
use anyhow::{Result, ensure};
use ghostty_vt::{
    Terminal,
    screen::CellWide,
    search::Search,
    selection::{FormatOptions, Selection},
    snapshot,
    terminal::{Point, PointCoordinate, PointSpace, ScrollViewport},
};
use rex_client::terminal::restore_snapshot;
use rex_commands::copy::{CopyCommand, Mode, Motion};

const MAX_LINK_LINE: u32 = 65536;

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

pub(crate) struct CopyMode {
    snapshot: Option<CopySnapshot>,
    view: CopyView,
}

struct CopySnapshot {
    terminal: Terminal,
    renderer: GridRenderer,
}

struct CopyView {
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

pub(crate) fn selected_text(term: &Terminal, selection: &Selection<'_>) -> Result<String> {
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

pub(crate) fn select_all(term: &Terminal) -> Result<()> {
    let range = term.select_all()?;
    term.set_selection(range.as_ref())?;
    Ok(())
}

pub(crate) fn copy_selected(term: &Terminal) -> Result<Option<String>> {
    term.selection()?
        .map(|r| selected_text(term, &r))
        .transpose()
}

impl CopyMode {
    pub(crate) async fn dispatch(
        mode: &mut Option<Self>,
        live: &Terminal,
        command: CopyCommand,
        count: u32,
    ) -> Result<Option<String>> {
        match command {
            CopyCommand::Enter => {
                *mode = Some(Self::enter(live)?);
                Ok(None)
            }
            CopyCommand::Exit => {
                *mode = None;
                Ok(None)
            }
            _ => {
                let result = match mode.as_mut() {
                    Some(m) => {
                        let terminal = m.snapshot.as_ref().map_or(live, |saved| &saved.terminal);
                        m.view.apply(terminal, command, count).await?
                    }
                    None => None,
                };
                if result.is_some() {
                    *mode = None;
                }
                Ok(result)
            }
        }
    }

    pub(crate) fn enter(live: &Terminal) -> Result<Self> {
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
            snapshot: None,
            view: CopyView {
                cursor,
                visual: None,
                cols,
                rows,
                height,
                top,
                last_search: None,
                last_find: None,
            },
        })
    }

    pub(crate) fn freeze(&mut self, live: &Terminal) -> Result<()> {
        if self.snapshot.is_none() {
            let bytes = snapshot::encode(live)?;
            self.snapshot = Some(CopySnapshot {
                terminal: restore_snapshot(snapshot::Decoder::from_slice(&bytes))?,
                renderer: GridRenderer::new()?,
            });
        }
        Ok(())
    }

    pub(crate) fn capture(
        &mut self,
        live: &mut Terminal,
        live_renderer: &mut GridRenderer,
    ) -> Result<GridFrame> {
        let borrowed = self.snapshot.is_none();
        let (terminal, renderer) = match self.snapshot.as_mut() {
            Some(saved) => (&mut saved.terminal, &mut saved.renderer),
            None => (live, live_renderer),
        };
        let offset = usize::try_from(terminal.scrollbar()?.offset)?;
        let top = self.view.top as usize;
        if offset == top {
            return self.view.capture(terminal, renderer);
        }
        let restore = if borrowed {
            Some(if terminal.is_viewport_active()? {
                ScrollViewport::Bottom
            } else {
                ScrollViewport::Row(offset)
            })
        } else {
            None
        };
        terminal.scroll_viewport(ScrollViewport::Row(top));
        let frame = self.view.capture(terminal, renderer);
        if let Some(restore) = restore {
            terminal.scroll_viewport(restore);
        }
        frame
    }

    pub(crate) fn link_at_cursor(&self, live: &Terminal) -> Result<Option<String>> {
        self.view
            .link_at_cursor(self.snapshot.as_ref().map_or(live, |saved| &saved.terminal))
    }
}

impl CopyView {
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

    fn capture(&self, terminal: &Terminal, renderer: &mut GridRenderer) -> Result<GridFrame> {
        let mut frame = renderer.capture(terminal)?;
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
        frame.set_copy_overlay(cursor, selection);
        Ok(frame)
    }

    fn link_at_cursor(&self, terminal: &Terminal) -> Result<Option<String>> {
        let mut cursor = self.cursor;
        let mut cell = terminal.grid_ref(cursor.grid())?;
        let wide = cell.cell()?.wide()?;
        if wide == CellWide::SpacerHead {
            return Ok(None);
        }
        if wide == CellWide::SpacerTail && cursor.col > 0 {
            cursor.col -= 1;
            cell = terminal.grid_ref(cursor.grid())?;
        }
        if let Some(uri) = hyperlink_at(&cell) {
            return Ok(Some(uri));
        }

        let max_rows = MAX_LINK_LINE / u32::from(self.cols);
        let wrapped = |row| {
            terminal
                .grid_ref(Position { row, col: 0 }.grid())?
                .row()?
                .is_wrapped()
        };
        let mut first = cursor.row;
        let mut last = cursor.row;
        while first > 0 && wrapped(first - 1)? {
            first -= 1;
            if last - first >= max_rows {
                return Ok(None);
            }
        }
        while last + 1 < self.rows && wrapped(last)? {
            last += 1;
            if last - first >= max_rows {
                return Ok(None);
            }
        }

        let mut line = String::new();
        let mut offset = 0;
        let mut graphemes = [char::default(); 32];
        for row in first..=last {
            for col in 0..self.cols {
                let p = Position { row, col };
                if p == cursor {
                    offset = line.len();
                }
                let cell = terminal.grid_ref(p.grid())?;
                match cell.cell()?.wide()? {
                    CellWide::SpacerHead | CellWide::SpacerTail => continue,
                    CellWide::Narrow | CellWide::Wide => {}
                }
                match cell.graphemes(&mut graphemes) {
                    Ok(0) => line.push(' '),
                    Ok(len) => line.extend(&graphemes[..len]),
                    Err(ghostty_vt::Error::OutOfSpace { .. }) => return Ok(None),
                    Err(error) => return Err(error.into()),
                }
                if line.len() > MAX_LINK_LINE as usize {
                    return Ok(None);
                }
            }
        }
        Ok(crate::terminal::preview::links_at(&line, offset)
            .into_iter()
            .next())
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
            while !super::worker::search_slice(&mut search, terminal)? {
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

    async fn apply(
        &mut self,
        terminal: &Terminal,
        command: CopyCommand,
        count: u32,
    ) -> Result<Option<String>> {
        let count = count.clamp(1, 9999);
        match command {
            CopyCommand::Enter | CopyCommand::Exit => (), // Handled by CopyMode::dispatch.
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
    use super::*;
    use ghostty_vt::terminal::Options;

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
        let mut copy = CopyMode::enter(&term)?;
        let view = &mut copy.view;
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
        let mut copy = CopyMode::enter(&live)?;
        copy.view.motion(&live, Motion::HistoryTop, 1)?;
        copy.view.motion(&live, Motion::Down, 1)?;
        copy.view
            .apply(&live, CopyCommand::Select(Mode::Block), 1)
            .await?;
        copy.view.motion(&live, Motion::Right, 2)?;
        copy.view.motion(&live, Motion::Down, 1)?;
        assert_eq!(
            copy.view.apply(&live, CopyCommand::Yank, 1).await?.unwrap(),
            "abc\nxyz"
        );
        copy.view.apply(&live, CopyCommand::SwapEnds, 1).await?;
        assert_eq!(copy.view.cursor, Position { row: 1, col: 0 });
        copy.view
            .apply(&live, CopyCommand::Select(Mode::Line), 1)
            .await?;
        let text = copy.view.apply(&live, CopyCommand::Yank, 1).await?.unwrap();
        assert_eq!(text.trim_end_matches('\n'), "abcde\nxyz12");
        assert_eq!(live.scrollbar()?.offset, saved);
        copy.view.motion(&live, Motion::HistoryBottom, 1)?;
        assert_eq!(live.scrollbar()?.offset, saved);
        Ok(())
    }

    #[tokio::test]
    async fn counted_big_word_motion_extends_through_punctuation_and_yank_exits() -> Result<()> {
        let term = fixture(24, 3, "one.two three four\r")?;
        let mut mode = None;
        CopyMode::dispatch(&mut mode, &term, CopyCommand::Enter, 1).await?;
        let extend = CopyCommand::Move {
            motion: Motion::BigWordEnd,
            extend: true,
        };
        CopyMode::dispatch(&mut mode, &term, extend, 2).await?;
        let text = CopyMode::dispatch(&mut mode, &term, CopyCommand::Yank, 1).await?;
        assert_eq!(text.as_deref(), Some("one.two three"));
        assert!(mode.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn word_character_and_text_search_use_ghostty_screen_coordinates() -> Result<()> {
        let term = fixture(24, 3, "one two.界x\r\nblank\r\none other\r\ndone")?;
        let mut copy = CopyMode::enter(&term)?;
        copy.view.motion(&term, Motion::HistoryTop, 1)?;
        copy.view.motion(&term, Motion::WordForward, 1)?;
        assert_eq!(copy.view.cursor.col, 4);
        copy.view.motion(&term, Motion::WordEnd, 1)?;
        assert_eq!(copy.view.cursor.col, 6);
        copy.view
            .apply(
                &term,
                CopyCommand::Find {
                    ch: Some('界'),
                    backward: false,
                    till: true,
                },
                1,
            )
            .await?;
        assert_eq!(copy.view.cursor.col, 7);
        copy.view.motion(&term, Motion::Right, 1)?;
        assert_eq!(copy.view.cursor.col, 8);
        copy.view.motion(&term, Motion::Right, 1)?;
        assert_eq!(copy.view.cursor.col, 10);
        copy.view.search(&term, "one".into(), false, 1).await?;
        assert_eq!(copy.view.cursor, Position { row: 2, col: 0 });
        copy.view.search_again(&term, true, 1)?;
        assert_eq!(copy.view.cursor, Position { row: 0, col: 0 });
        copy.view
            .apply(&term, CopyCommand::Select(Mode::Character), 1)
            .await?;
        copy.view.motion(&term, Motion::WordEnd, 1)?;
        assert_eq!(
            copy.view.apply(&term, CopyCommand::Yank, 1).await?.unwrap(),
            "one"
        );
        Ok(())
    }

    #[test]
    fn select_all_reads_history_and_unwraps_wide_and_combining_text() -> Result<()> {
        let term = fixture(5, 2, "one\r\na界e\u{301}xyz\r\nend")?;
        select_all(&term)?;
        assert_eq!(
            copy_selected(&term)?.unwrap().trim_end_matches('\n'),
            "one\na界e\u{301}xyz\nend"
        );
        Ok(())
    }

    #[tokio::test]
    async fn copy_search_yields_and_preserves_order_and_direction_after_live_output() -> Result<()>
    {
        let mut live = fixture(24, 3, &format!("{}tail", "word word\r\n".repeat(1_200)))?;
        let mut copy = CopyMode::enter(&live)?;
        copy.view.motion(&live, Motion::HistoryTop, 1)?;
        copy.view.search(&live, "tail".into(), false, 1).await?;
        let before = copy.view.cursor;
        {
            let search = copy.view.search(&live, "word".into(), true, 1);
            tokio::pin!(search);
            assert!(futures_util::poll!(search.as_mut()).is_pending());
        }
        assert_eq!(copy.view.cursor, before);
        assert_eq!(copy.view.last_search.as_ref().unwrap().text, "tail");
        copy.view.search(&live, "word".into(), true, 1).await?;
        let hits = &copy.view.last_search.as_ref().unwrap().hits;
        assert_eq!(hits.len(), 2_400);
        assert!(hits.is_sorted());
        assert_eq!(copy.view.cursor, Position { row: 1_199, col: 5 });
        copy.freeze(&live)?;
        live.vt_write(b"\x1b[3J\x1b[2J\x1b[Hchanged");
        let mut mode = Some(copy);
        CopyMode::dispatch(
            &mut mode,
            &live,
            CopyCommand::SearchAgain { opposite: false },
            2,
        )
        .await?;
        assert_eq!(
            mode.as_ref().unwrap().view.cursor,
            Position { row: 1_198, col: 5 }
        );
        CopyMode::dispatch(
            &mut mode,
            &live,
            CopyCommand::Search {
                text: "word".into(),
                backward: false,
            },
            3,
        )
        .await?;
        assert_eq!(
            mode.as_ref().unwrap().view.cursor,
            Position { row: 0, col: 0 }
        );
        CopyMode::dispatch(
            &mut mode,
            &live,
            CopyCommand::SearchAgain { opposite: false },
            1,
        )
        .await?;
        assert_eq!(mode.unwrap().view.cursor, Position { row: 0, col: 5 });
        Ok(())
    }

    #[tokio::test]
    async fn copy_cursor_resolves_a_wrapped_url_outside_the_viewport() -> Result<()> {
        let url = "https://example.test/alpha/bravo/charlie?x=1";
        let term = fixture(14, 2, &format!("界 {url}\r\nlast line\r\nend"))?;
        let mut copy = CopyMode::enter(&term)?;
        copy.view.search(&term, "charlie".into(), false, 1).await?;
        assert!(copy.view.top > 0);
        let cursor = copy.view.cursor;
        assert_eq!(copy.link_at_cursor(&term)?.as_deref(), Some(url));
        assert_eq!(copy.view.cursor, cursor);
        copy.view.motion(&term, Motion::HistoryBottom, 1)?;
        assert!(copy.link_at_cursor(&term)?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn copy_cursor_prefers_osc8_and_resolves_a_plain_path_beside_it() -> Result<()> {
        let term = fixture(
            50,
            2,
            "\x1b]8;;https://example.test/target\x1b\\visible.txt\x1b]8;;\x1b\\ ./界.txt\r\nend",
        )?;
        let mut copy = CopyMode::enter(&term)?;
        copy.view.search(&term, "visible".into(), false, 1).await?;
        assert_eq!(
            copy.link_at_cursor(&term)?.as_deref(),
            Some("https://example.test/target")
        );
        copy.view.motion(&term, Motion::Right, 11)?;
        assert!(copy.link_at_cursor(&term)?.is_none());
        copy.view.motion(&term, Motion::Right, 2)?;
        assert_eq!(copy.link_at_cursor(&term)?.as_deref(), Some("./界.txt"));
        Ok(())
    }

    #[tokio::test]
    async fn history_navigation_shares_an_idle_terminal_and_freezes_before_output() -> Result<()> {
        let original = fixture(
            40,
            2,
            &format!(
                "https://example.test/original\r\n{}after",
                "terminal history\r\n".repeat(2_400)
            ),
        )?;
        let bytes = snapshot::encode(&original)?;
        let mut live = restore_snapshot(snapshot::Decoder::from_slice(&bytes))?;
        let mut copy = Some(CopyMode::enter(&live)?);
        CopyMode::dispatch(
            &mut copy,
            &live,
            CopyCommand::Move {
                motion: Motion::HistoryTop,
                extend: false,
            },
            1,
        )
        .await?;
        let mode = copy
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("copy mode ended"))?;
        let mut renderer = GridRenderer::new()?;
        assert!(live.is_viewport_active()?);
        mode.capture(&mut live, &mut renderer)?;
        assert!(mode.snapshot.is_none());
        assert!(live.is_viewport_active()?);

        mode.freeze(&live)?;
        live.vt_write(b"\x1b[3J\x1b[2J\x1b[Hnew live output");
        assert_eq!(
            mode.link_at_cursor(&live)?.as_deref(),
            Some("https://example.test/original")
        );
        mode.capture(&mut live, &mut renderer)?;
        assert!(live.is_viewport_active()?);
        Ok(())
    }
}
