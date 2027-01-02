//! Time-sliced Ghostty search and visible match ranges.

use crate::selection::GridPoint;
use anyhow::Result;
use ghostty_vt::{
    Terminal,
    search::{Search, Status},
    selection::Selection,
    terminal::PointSpace,
};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default)]
pub struct FindMarks {
    pub count: usize,
    pub selected: Option<(GridPoint, GridPoint)>,
    pub visible: Arc<[(GridPoint, GridPoint)]>,
}

pub fn search_slice(search: &mut Search, terminal: &Terminal) -> Result<bool> {
    let deadline = Instant::now() + Duration::from_millis(3);
    loop {
        match search.status()? {
            Status::Complete => return Ok(true),
            Status::Running => {
                search.tick()?;
            }
            Status::FeedRequired => search.feed(terminal)?,
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
    }
}

pub fn advance_find(search: &mut Search, terminal: &Terminal) -> Result<(FindMarks, bool)> {
    search.feed(terminal)?;
    search_slice(search, terminal)?;
    let count = search.total_matches()?;
    if count > 0 && search.selected_index()?.is_none() {
        search.select_next(terminal)?;
        search.feed(terminal)?;
    }
    let to_viewport = |selection: Selection<'_>| -> Result<Option<(GridPoint, GridPoint)>> {
        let Some(start) = terminal.point_from_grid_ref(&selection.start(), PointSpace::Viewport)?
        else {
            return Ok(None);
        };
        let Some(end) = terminal.point_from_grid_ref(&selection.end(), PointSpace::Viewport)?
        else {
            return Ok(None);
        };
        Ok(Some((
            GridPoint {
                row: start.y.try_into()?,
                col: start.x,
            },
            GridPoint {
                row: end.y.try_into()?,
                col: end.x,
            },
        )))
    };
    let mut visible = Vec::new();
    for selection in search.viewport_matches(terminal)? {
        if let Some(range) = to_viewport(selection)? {
            visible.push(range);
        }
    }
    visible.sort_unstable();
    let selected = search
        .selected_match(terminal)?
        .map(to_viewport)
        .transpose()?
        .flatten();
    Ok((
        FindMarks {
            count,
            visible: visible.into(),
            selected,
        },
        search.status()? != Status::Complete,
    ))
}

#[cfg(test)]
mod tests {
    use super::advance_find;
    use crate::selection::{GridPoint, selected_text};
    use anyhow::Result;
    use ghostty_vt::{
        Terminal,
        search::Search,
        selection::Selection,
        terminal::{Options, Point, PointCoordinate},
    };

    #[test]
    fn find_navigates_between_scrollback_and_the_live_screen() -> Result<()> {
        let mut terminal = Terminal::new(Options {
            cols: 24,
            rows: 3,
            ..Default::default()
        })?;
        terminal.vt_write("first needle\r\n2\r\n3\r\n4\r\nlast needle".as_bytes());
        let mut search = Search::new(&terminal)?;
        search.set_needle(&terminal, Some("needle"))?;
        let cell = |p: GridPoint| {
            terminal.grid_ref(Point::Viewport(PointCoordinate {
                x: p.col,
                y: u32::from(p.row),
            }))
        };
        let mut results = Vec::new();
        for _ in 0..2 {
            let mut search_step = advance_find(&mut search, &terminal)?;
            while search_step.1 {
                search_step = advance_find(&mut search, &terminal)?;
            }
            let marks = search_step.0;
            assert_eq!(marks.count, 2);
            let (start, end) = marks.selected.expect("selected match scrolled into view");
            assert!(marks.visible.contains(&(start, end)));
            let hit = Selection::new(cell(start)?, cell(end)?, false);
            assert_eq!(selected_text(&terminal, &hit)?, "needle");
            let line_start = GridPoint { col: 0, ..start };
            let line = Selection::new(cell(line_start)?, cell(end)?, false);
            results.push(selected_text(&terminal, &line)?);
            assert!(search.select_next(&terminal)?);
        }
        results.sort();
        assert_eq!(results, ["first needle", "last needle"]);
        Ok(())
    }
}
