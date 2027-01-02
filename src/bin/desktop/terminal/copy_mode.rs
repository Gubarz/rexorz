//! Copy-mode lifecycle, frozen terminal rendering and desktop link detection.

use crate::terminal::grid::{GridFrame, GridRenderer};
use anyhow::Result;
use ghostty_vt::{
    Terminal,
    screen::CellWide,
    snapshot,
    terminal::{Point, PointCoordinate, ScrollViewport},
};
use rex_commands::copy::CopyCommand;
use rex_terminal_model::{copy::CopyView, grid::hyperlink_at, restore_snapshot};

const MAX_LINK_LINE: u32 = 65536;

pub(crate) struct CopyMode {
    snapshot: Option<CopySnapshot>,
    view: CopyView,
}

struct CopySnapshot {
    terminal: Terminal,
    renderer: GridRenderer,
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
        Ok(Self {
            snapshot: None,
            view: CopyView::enter(live)?,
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
        let top = self.view.top() as usize;
        let restore = if borrowed && offset != top {
            Some(if terminal.is_viewport_active()? {
                ScrollViewport::Bottom
            } else {
                ScrollViewport::Row(offset)
            })
        } else {
            None
        };
        if offset != top {
            terminal.scroll_viewport(ScrollViewport::Row(top));
        }
        let frame = renderer.capture(terminal);
        if let Some(restore) = restore {
            terminal.scroll_viewport(restore);
        }
        let mut frame = frame?;
        let (cursor, ranges) = self.view.overlay();
        frame.set_copy_overlay(cursor, ranges);
        Ok(frame)
    }

    pub(crate) fn link_at_cursor(&self, live: &Terminal) -> Result<Option<String>> {
        let terminal = self.snapshot.as_ref().map_or(live, |saved| &saved.terminal);
        let mut cursor = self.view.screen_cursor();
        let (cols, rows) = self.view.screen_size();
        let mut cell = terminal.grid_ref(Point::Screen(cursor))?;
        let wide = cell.cell()?.wide()?;
        if wide == CellWide::SpacerHead {
            return Ok(None);
        }
        if wide == CellWide::SpacerTail && cursor.x > 0 {
            cursor.x -= 1;
            cell = terminal.grid_ref(Point::Screen(cursor))?;
        }
        if let Some(uri) = hyperlink_at(&cell) {
            return Ok(Some(uri));
        }

        let max_rows = MAX_LINK_LINE / u32::from(cols);
        let wrapped = |row| {
            terminal
                .grid_ref(Point::Screen(PointCoordinate { x: 0, y: row }))?
                .row()?
                .is_wrapped()
        };
        let mut first = cursor.y;
        let mut last = cursor.y;
        while first > 0 && wrapped(first - 1)? {
            first -= 1;
            if last - first >= max_rows {
                return Ok(None);
            }
        }
        while last + 1 < rows && wrapped(last)? {
            last += 1;
            if last - first >= max_rows {
                return Ok(None);
            }
        }

        let mut line = String::new();
        let mut offset = 0;
        let mut graphemes = [char::default(); 32];
        for row in first..=last {
            for col in 0..cols {
                let p = PointCoordinate { x: col, y: row };
                if p == cursor {
                    offset = line.len();
                }
                let cell = terminal.grid_ref(Point::Screen(p))?;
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
}

#[cfg(test)]
mod tests {
    use super::CopyMode;
    use crate::terminal::grid::GridRenderer;
    use anyhow::Result;
    use ghostty_vt::{
        Terminal, snapshot,
        terminal::{Options, PointCoordinate, ScrollViewport},
    };
    use rex_commands::copy::{CopyCommand, Motion};
    use rex_terminal_model::{restore_snapshot, selection::GridPoint};

    fn fixture(cols: u16, rows: u16, text: &str) -> Result<Terminal> {
        let mut terminal = Terminal::new(Options {
            cols,
            rows,
            ..Default::default()
        })?;
        terminal.vt_write(text.as_bytes());
        Ok(terminal)
    }

    fn search(text: &str, backward: bool) -> CopyCommand {
        CopyCommand::Search {
            text: text.into(),
            backward,
        }
    }

    fn movement(motion: Motion) -> CopyCommand {
        CopyCommand::Move {
            motion,
            extend: false,
        }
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
    async fn copy_search_yields_and_preserves_order_and_direction_after_live_output() -> Result<()>
    {
        let mut live = fixture(24, 3, &format!("{}tail", "word word\r\n".repeat(1_200)))?;
        let mut copy = CopyMode::enter(&live)?;
        copy.view
            .apply(&live, movement(Motion::HistoryTop), 1)
            .await?;
        copy.view.apply(&live, search("tail", false), 1).await?;
        let before = copy.view.screen_cursor();
        {
            let pending = copy.view.apply(&live, search("word", true), 1);
            tokio::pin!(pending);
            assert!(futures_util::poll!(pending.as_mut()).is_pending());
        }
        assert_eq!(copy.view.screen_cursor(), before);
        copy.view.apply(&live, search("word", true), 1).await?;
        assert_eq!(
            copy.view.screen_cursor(),
            PointCoordinate { x: 5, y: 1_199 }
        );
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
            mode.as_ref().unwrap().view.screen_cursor(),
            PointCoordinate { x: 5, y: 1_198 }
        );
        CopyMode::dispatch(&mut mode, &live, search("word", false), 3).await?;
        assert_eq!(
            mode.as_ref().unwrap().view.screen_cursor(),
            PointCoordinate { x: 0, y: 0 }
        );
        CopyMode::dispatch(
            &mut mode,
            &live,
            CopyCommand::SearchAgain { opposite: false },
            1,
        )
        .await?;
        assert_eq!(
            mode.unwrap().view.screen_cursor(),
            PointCoordinate { x: 5, y: 0 }
        );
        Ok(())
    }

    #[tokio::test]
    async fn copy_cursor_resolves_a_wrapped_url_outside_the_viewport() -> Result<()> {
        let url = "https://example.test/alpha/bravo/charlie?x=1";
        let term = fixture(14, 2, &format!("界 {url}\r\nlast line\r\nend"))?;
        let mut copy = CopyMode::enter(&term)?;
        copy.view.apply(&term, search("charlie", false), 1).await?;
        assert!(copy.view.top() > 0);
        let cursor = copy.view.screen_cursor();
        assert_eq!(copy.link_at_cursor(&term)?.as_deref(), Some(url));
        assert_eq!(copy.view.screen_cursor(), cursor);
        copy.view
            .apply(&term, movement(Motion::HistoryBottom), 1)
            .await?;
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
        copy.view.apply(&term, search("visible", false), 1).await?;
        assert_eq!(
            copy.link_at_cursor(&term)?.as_deref(),
            Some("https://example.test/target")
        );
        copy.view.apply(&term, movement(Motion::Right), 11).await?;
        assert!(copy.link_at_cursor(&term)?.is_none());
        copy.view.apply(&term, movement(Motion::Right), 2).await?;
        assert_eq!(copy.link_at_cursor(&term)?.as_deref(), Some("./界.txt"));
        Ok(())
    }

    #[tokio::test]
    async fn borrowed_capture_restores_a_scrolled_viewport() -> Result<()> {
        let mut live = fixture(12, 2, "first\r\nsecond\r\nthird\r\nlast")?;
        live.scroll_viewport(ScrollViewport::Row(1));
        let saved = live.scrollbar()?.offset;
        let mut copy = CopyMode::enter(&live)?;
        copy.view
            .apply(&live, movement(Motion::HistoryTop), 1)
            .await?;
        let mut renderer = GridRenderer::new()?;
        let frame = copy.capture(&mut live, &mut renderer)?;
        let start = GridPoint { row: 0, col: 0 };
        assert_eq!(frame.cursor, Some(start));
        assert_eq!(
            frame.selected_text(start, GridPoint { row: 0, col: 4 }),
            "first"
        );
        assert_eq!(live.scrollbar()?.offset, saved);
        assert!(!live.is_viewport_active()?);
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
        CopyMode::dispatch(&mut copy, &live, movement(Motion::HistoryTop), 1).await?;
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
