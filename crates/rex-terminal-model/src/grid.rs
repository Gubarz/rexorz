//! Capture terminal cells and text from Ghostty render-state rows.

use anyhow::Result;
use ghostty_vt::{
    Terminal,
    render::{CellIteration, CellIterator, Colors, RowIteration},
    screen::{CellContentTag, CellWide, GridRef},
    style::{RgbColor, Style, StyleColor, Underline},
};
use std::ops::Range;

pub fn color(c: RgbColor) -> u32 {
    u32::from_be_bytes([0, c.r, c.g, c.b])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellStyle {
    pub foreground: u32,
    pub background: u32,
    pub bold: bool,
    pub italic: bool,
    pub underline: Underline,
    pub underline_color: Option<u32>,
    pub strike: bool,
    pub overline: bool,
    pub hidden: bool,
    pub bright_fg: Option<u32>,
    pub extended_fg: bool,
}

#[derive(Debug)]
pub struct Cell {
    end: usize, // UTF-8 offset in the row's shared string
    pub wide: CellWide,
    pub empty: bool,
    pub style: CellStyle,
}

#[derive(Debug)]
pub struct CapturedRow {
    links: Vec<(Range<u16>, String)>,
    selection: Option<(u16, u16)>,
    text: String,
    cells: Vec<Cell>,
    // Everything after this column is already painted by the viewport's background fill.
    painted_columns: usize,
    has_background: bool,
    soft_wrap: bool,
}

impl CapturedRow {
    pub fn links(&self) -> &[(Range<u16>, String)] {
        &self.links
    }

    pub fn selection(&self) -> Option<(u16, u16)> {
        self.selection
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    #[inline]
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    pub fn painted_columns(&self) -> usize {
        self.painted_columns
    }

    pub fn has_background(&self) -> bool {
        self.has_background
    }

    pub fn soft_wrap(&self) -> bool {
        self.soft_wrap
    }

    /// Returns the text for a half-open range of terminal columns.
    ///
    /// # Panics
    /// The range must be ordered and within `0..self.cells().len()`.
    #[inline]
    pub fn text_at(&self, cols: Range<usize>) -> &str {
        let offset = |col: usize| col.checked_sub(1).map_or(0, |i| self.cells[i].end);
        &self.text[offset(cols.start)..offset(cols.end)]
    }

    /// Whether the cell contains a single narrow ASCII character.
    ///
    /// # Panics
    /// The column must be less than `self.cells().len()`.
    #[inline]
    pub fn single_ascii(&self, col: usize) -> bool {
        self.cells[col].wide == CellWide::Narrow && self.text_at(col..col + 1).len() == 1
    }
}

impl CellStyle {
    pub fn default_for(colors: &Colors) -> Self {
        Self {
            foreground: color(colors.foreground),
            background: color(colors.background),
            bold: false,
            italic: false,
            underline: Underline::None,
            underline_color: None,
            strike: false,
            overline: false,
            hidden: false,
            bright_fg: None,
            extended_fg: false,
        }
    }

    fn from_style(style: Style, inline_bg: Option<RgbColor>, colors: &Colors) -> Self {
        let mut fg = match style.fg_color {
            StyleColor::None => colors.foreground,
            StyleColor::Rgb(c) => c,
            StyleColor::Palette(i) => colors.palette[usize::from(i.0)],
        };
        let mut bg = inline_bg.unwrap_or_else(|| match style.bg_color {
            StyleColor::None => colors.background,
            StyleColor::Rgb(c) => c,
            StyleColor::Palette(i) => colors.palette[usize::from(i.0)],
        });
        if style.inverse {
            std::mem::swap(&mut fg, &mut bg);
        }
        if style.faint {
            let mix = |a: u8, b: u8| ((u16::from(a) + u16::from(b)) / 2) as u8;
            fg = RgbColor {
                r: mix(fg.r, bg.r),
                g: mix(fg.g, bg.g),
                b: mix(fg.b, bg.b),
            };
        }
        let underline_color = match style.underline_color {
            StyleColor::None => None,
            StyleColor::Rgb(c) => Some(color(c)),
            StyleColor::Palette(i) => Some(color(colors.palette[usize::from(i.0)])),
        };
        Self {
            foreground: color(fg),
            background: color(bg),
            bold: style.bold,
            italic: style.italic,
            underline: style.underline,
            underline_color,
            strike: style.strikethrough,
            overline: style.overline,
            hidden: style.invisible,
            bright_fg: match style.fg_color {
                StyleColor::Palette(i) if i.0 < 8 && style.bold && !style.inverse => {
                    let mut bright = colors.palette[usize::from(i.0) + 8];
                    if style.faint {
                        let mix = |a: u8, b: u8| ((u16::from(a) + u16::from(b)) / 2) as u8;
                        bright = RgbColor {
                            r: mix(bright.r, bg.r),
                            g: mix(bright.g, bg.g),
                            b: mix(bright.b, bg.b),
                        };
                    }
                    Some(color(bright))
                }
                _ => None,
            },
            extended_fg: match if style.inverse {
                style.bg_color
            } else {
                style.fg_color
            } {
                StyleColor::Rgb(_) => true,
                StyleColor::Palette(i) => i.0 >= 16,
                _ => false,
            },
        }
    }
}

struct HyperlinkBuffer {
    inline: [u8; 512],
    overflow: Vec<u8>,
}

impl HyperlinkBuffer {
    fn new() -> Self {
        Self {
            inline: [0; 512],
            overflow: Vec::new(),
        }
    }

    fn bytes(&mut self) -> &mut [u8] {
        if self.overflow.is_empty() {
            &mut self.inline
        } else {
            &mut self.overflow
        }
    }

    fn read(&mut self, grid: &GridRef<'_>) -> Option<&[u8]> {
        let len = match grid.hyperlink_uri(self.bytes()) {
            Ok(n) => n,
            Err(ghostty_vt::Error::OutOfSpace { required }) if required <= 65536 => {
                self.overflow.resize(required, 0);
                grid.hyperlink_uri(&mut self.overflow).ok()?
            }
            _ => return None,
        };
        (len != 0).then_some(&self.bytes()[..len])
    }
}

pub fn hyperlink_at(grid: &GridRef<'_>) -> Option<String> {
    std::str::from_utf8(HyperlinkBuffer::new().read(grid)?)
        .ok()
        .map(str::to_owned)
}

/// Reuse the Ghostty cell iterator and scratch storage across rows and frames.
pub struct RowReader {
    iter: CellIterator,
    uri_buffer: HyperlinkBuffer,
    style_cache: Vec<(ghostty_vt::style::Id, CellStyle)>,
}

impl RowReader {
    pub fn new() -> Result<Self> {
        Ok(Self {
            iter: CellIterator::new()?,
            uri_buffer: HyperlinkBuffer::new(),
            style_cache: Vec::new(),
        })
    }

    pub fn capture(
        &mut self,
        terminal: &Terminal,
        row: &RowIteration<'_>,
        y: u16,
        colors: &Colors,
        default_style: CellStyle,
        selection: Option<(u16, u16)>,
    ) -> Result<CapturedRow> {
        let Self {
            iter,
            uri_buffer,
            style_cache,
        } = self;
        let raw_cells = row.raw_cells()?;
        let mut links: Vec<(Range<u16>, String)> = Vec::new();
        let mut text = String::with_capacity(raw_cells.len());
        let mut cells = Vec::with_capacity(raw_cells.len());
        let mut painted_columns = 0;
        let mut has_background = false;
        let raw_row = row.raw_row()?;
        let row_has_links = raw_row.has_hyperlink()?;
        let row_styled = raw_row.is_styled()?;
        let default_background = default_style.background;
        style_cache.clear();
        struct LazyCells<'a, 'b> {
            pending: Option<&'a mut CellIterator>,
            active: Option<CellIteration<'a>>,
            row: &'a RowIteration<'b>,
        }
        impl<'a> LazyCells<'a, '_> {
            fn select(&mut self, col: u16) -> Result<&mut CellIteration<'a>> {
                let iter = match &mut self.active {
                    Some(active) => active,
                    slot @ None => {
                        let pending = self.pending.take().ok_or(ghostty_vt::Error::InvalidValue)?;
                        slot.insert(pending.update(self.row)?)
                    }
                };
                iter.select(col)?;
                Ok(iter)
            }
        }
        let mut lazy_cells = LazyCells {
            pending: Some(iter),
            active: None,
            row,
        };
        // Plain cells (non-grapheme, non-hyperlink) are fully determined by their raw cell value.
        let mut last_plain: Option<(
            ghostty_vt::screen::Cell,
            CellWide,
            Option<char>,
            bool,
            CellStyle,
        )> = None;
        let mut last_style_raw: Option<(ghostty_vt::screen::Cell, CellStyle)> = None;
        let mut push_cell = |wide: CellWide, empty: bool, style: CellStyle, end: usize| {
            has_background |= style.background != default_background;
            if !empty
                || style.background != default_background
                || style.underline != Underline::None
                || style.strike
                || style.overline
            {
                painted_columns = cells.len() + if wide == CellWide::Wide { 2 } else { 1 };
            }
            cells.push(Cell {
                end,
                wide,
                empty,
                style,
            });
        };
        for (col_index, &raw) in raw_cells.iter().enumerate() {
            if let Some((last_raw, wide, ch, empty, style)) = last_plain
                && raw == last_raw
            {
                if let Some(ch) = ch {
                    text.push(ch);
                } else if wide == CellWide::Narrow {
                    text.push(' ');
                }
                push_cell(wide, empty, style, text.len());
                continue;
            }
            let has_hyperlink = row_has_links && raw.has_hyperlink()?;
            if has_hyperlink {
                use ghostty_vt::terminal::{Point, PointCoordinate};
                let x = col_index as u16;
                let grid =
                    terminal.grid_ref(Point::Viewport(PointCoordinate { x, y: u32::from(y) }))?;
                if let Some(uri) = uri_buffer.read(&grid) {
                    if let Some((span, last)) = links.last_mut()
                        && span.end == x
                        && last.as_bytes() == uri
                    {
                        span.end = x + 1;
                    } else if let Ok(uri) = std::str::from_utf8(uri) {
                        links.push((x..x + 1, uri.to_owned()));
                    }
                }
            }
            let wide = raw.wide()?;
            let tag = raw.content_tag()?;
            let before = text.len();
            let mut single_char = None;
            // Kitty encodes image coordinates in a placeholder and its combining marks.
            // Ghostty already supplies those placements to the image renderer.
            const KITTY_PLACEHOLDER: char = '\u{10eeee}';
            match tag {
                CellContentTag::Codepoint => {
                    let cp = raw.codepoint()?;
                    if cp != 0 && cp != KITTY_PLACEHOLDER as u32 {
                        let ch = char::from_u32(cp).ok_or(ghostty_vt::Error::InvalidValue)?;
                        text.push(ch);
                        single_char = Some(ch);
                    }
                }
                CellContentTag::CodepointGrapheme => {
                    lazy_cells
                        .select(col_index as u16)?
                        .graphemes_utf8(&mut text)?;
                    if text[before..].starts_with(KITTY_PLACEHOLDER) {
                        text.truncate(before);
                    }
                }
                CellContentTag::BgColorPalette | CellContentTag::BgColorRgb => {}
            }
            let empty = text.len() == before;
            if empty && wide == CellWide::Narrow {
                text.push(' ');
            }
            let inline_bg = match tag {
                CellContentTag::BgColorPalette => {
                    Some(colors.palette[usize::from(raw.bg_color_palette()?.0)])
                }
                CellContentTag::BgColorRgb => Some(raw.bg_color_rgb()?),
                _ => None,
            };
            let style = if !row_styled && inline_bg.is_none() {
                default_style
            } else if let Some((last_raw, style)) = last_style_raw
                && last_raw == raw
            {
                style
            } else {
                let has_styling = row_styled && raw.has_styling()?;
                let style = if !has_styling {
                    match inline_bg {
                        Some(bg) => CellStyle {
                            background: color(bg),
                            ..default_style
                        },
                        None => default_style,
                    }
                } else if inline_bg.is_none() {
                    let id = raw.style_id()?;
                    if let Some((_, cached)) = style_cache.iter().find(|(k, _)| *k == id) {
                        *cached
                    } else {
                        let resolved = CellStyle::from_style(
                            lazy_cells.select(col_index as u16)?.style()?,
                            None,
                            colors,
                        );
                        style_cache.push((id, resolved));
                        resolved
                    }
                } else {
                    CellStyle::from_style(
                        lazy_cells.select(col_index as u16)?.style()?,
                        inline_bg,
                        colors,
                    )
                };
                last_style_raw = Some((raw, style));
                style
            };
            if tag != CellContentTag::CodepointGrapheme && !has_hyperlink {
                last_plain = Some((raw, wide, single_char, empty, style));
            }
            push_cell(wide, empty, style, text.len());
        }
        Ok(CapturedRow {
            links,
            text,
            cells,
            painted_columns,
            has_background,
            soft_wrap: raw_row.is_wrapped()?,
            selection,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{CapturedRow, CellStyle, RowReader, color};
    use anyhow::Result;
    use ghostty_vt::{
        Terminal,
        render::{Colors, RenderState, RowIterator},
        terminal::Options,
    };

    fn capture(term: &Terminal) -> Result<(Vec<CapturedRow>, Colors)> {
        let mut state = RenderState::new()?;
        let snapshot = state.update(term)?;
        let colors = snapshot.colors()?;
        let default_style = CellStyle::default_for(&colors);
        let mut rows = RowIterator::new()?;
        let mut iter = rows.update(&snapshot)?;
        let mut reader = RowReader::new()?;
        let mut lines = Vec::new();
        while let Some(row) = iter.next() {
            let y = lines.len() as u16;
            lines.push(reader.capture(term, row, y, &colors, default_style, None)?);
        }
        Ok((lines, colors))
    }

    #[test]
    fn paint_extent_keeps_wide_glyphs_and_erased_backgrounds() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 80,
            rows: 3,
            ..Default::default()
        })?;
        term.vt_write("x界\r\n\x1b[41m\x1b[K".as_bytes());
        let (lines, _) = capture(&term)?;
        assert_eq!(lines[0].text_at(1..3), "界");
        assert_eq!(lines[0].painted_columns(), 3);
        assert_eq!(lines[1].painted_columns(), 80);
        assert!(lines[1].has_background());
        assert_eq!(lines[2].painted_columns(), 0);
        assert!(!lines[2].has_background());
        Ok(())
    }

    #[test]
    fn adjacent_erased_colors_and_linked_graphemes_keep_their_attributes() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 18,
            rows: 2,
            ..Default::default()
        })?;
        // Erase the first two cells with inline RGB and the next two with a palette color.
        term.vt_write(b"\x1b[48;2;1;2;3m\x1b[2X\x1b[3G\x1b[44m\x1b[2X\x1b[0m");
        term.vt_write("\r\nA\x1b]8;;https://example.org\x1b\\e\u{301}z\x1b]8;;\x1b\\B".as_bytes());
        let (lines, colors) = capture(&term)?;
        let cells = lines[0].cells();
        assert_eq!(cells[0].style.background, 0x010203);
        assert_eq!(cells[1].style, cells[0].style);
        assert_eq!(cells[2].style.background, color(colors.palette[4]));
        assert_eq!(cells[3].style, cells[2].style);
        assert_eq!(cells[4].style.background, color(colors.background));
        assert_eq!(lines[0].painted_columns(), 4);
        assert_eq!(lines[1].text_at(1..3), "e\u{301}z");
        assert_eq!(lines[1].links(), [(1..3, "https://example.org".into())]);
        Ok(())
    }

    #[test]
    fn kitty_placeholders_reserve_cells_without_painting_glyphs() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 10,
            rows: 2,
            ..Default::default()
        })?;
        term.vt_write("a\u{10eeee}\u{305}\u{305}\u{10eeee}\u{10eeee}e\u{301}".as_bytes());
        let (lines, _) = capture(&term)?;
        let row = &lines[0];
        assert_eq!(row.text_at(0..5), "a   e\u{301}");
        assert!(row.cells()[1..4].iter().all(|cell| cell.empty));
        Ok(())
    }
}
