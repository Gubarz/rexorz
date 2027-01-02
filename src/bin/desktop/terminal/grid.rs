use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, Mutex},
};

use crate::{config::preferences::Preferences, settings::options::terminal as settings};
use anyhow::Result;
mod colors;
mod graphics;
mod images;
use ghostty_vt::{
    Terminal,
    render::{
        CellIteration, CellIterator, Colors, CursorVisualStyle, Dirty, ImageLayer, RenderState,
        RowId, RowIteration, RowIterator,
    },
    screen::{CellContentTag, CellWide, GridRef, Screen},
    style::{RgbColor, Style, StyleColor, Underline},
    terminal::{Mode, Scrollbar},
};
use gpui::{
    App, BorderStyle, Bounds, ContentMask, Font, FontFeatures, Hsla, Pixels, Point,
    StrikethroughStyle, TextRun, UnderlineStyle, Window, fill, font, outline, point, px, rgb, size,
};

pub const DEFAULT_FONT_SIZE: f32 = 12.;

#[cfg(windows)]
pub(crate) fn register_bundled_fonts(cx: &App) -> Result<()> {
    let fonts: [&[u8]; 4] = [
        include_bytes!("../../../../assets/fonts/IBMPlexMono-Regular.ttf"),
        include_bytes!("../../../../assets/fonts/IBMPlexMono-Bold.ttf"),
        include_bytes!("../../../../assets/fonts/IBMPlexMono-Italic.ttf"),
        include_bytes!("../../../../assets/fonts/IBMPlexMono-BoldItalic.ttf"),
    ];
    cx.text_system()
        .add_fonts(fonts.into_iter().map(std::borrow::Cow::Borrowed).collect())
}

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

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CellMetrics {
    pub width: Pixels,
    pub height: Pixels,
    pub font_size: f32,
    monospaced: bool,
}

impl CellMetrics {
    pub fn for_font(window: &Window, font_size: f32, font: &Font, prefs: &Preferences) -> Self {
        let system = window.text_system();
        let face = system.resolve_font(font);
        let monospaced = system.advance(face, px(font_size), 'i').ok()
            == system.advance(face, px(font_size), 'W').ok();
        let width = system
            .advance(face, px(font_size), 'M')
            .map(|advance| advance.width.ceil())
            .unwrap_or(px(9.))
            .max(px(1.));
        let height = (system.ascent(face, px(font_size)) + system.descent(face, px(font_size)))
            .ceil()
            .max(px((font_size * 4. / 3.).ceil()));
        let spacing =
            settings::adjustment(prefs.text(settings::CHARACTER_SPACING), f32::from(width))
                .unwrap_or(0.);
        let extra = prefs
            .value(settings::LINE_HEIGHT)
            .as_f64()
            .unwrap_or_default() as f32;
        Self {
            width: (width + px(spacing)).max(px(1.)),
            height: (height + px(extra)).max(px(1.)),
            font_size,
            monospaced,
        }
    }

    pub fn point_at(
        self,
        bounds: Bounds<Pixels>,
        position: Point<Pixels>,
        cols: u16,
        rows: u16,
    ) -> GridPoint {
        GridPoint {
            col: (((position.x - bounds.origin.x) / self.width).floor() as u16)
                .min(cols.saturating_sub(1)),
            row: (((position.y - bounds.origin.y) / self.height).floor() as u16)
                .min(rows.saturating_sub(1)),
        }
    }

    pub fn cell_bounds(self, bounds: Bounds<Pixels>, cell: GridPoint) -> Bounds<Pixels> {
        Bounds::new(
            point(
                bounds.origin.x + self.width * f32::from(cell.col),
                bounds.origin.y + self.height * f32::from(cell.row),
            ),
            size(self.width, self.height),
        )
    }
}

pub fn terminal_font(window: &Window, prefs: &Preferences) -> Font {
    let system = window.text_system();
    let configured = prefs
        .font_family
        .as_deref()
        .and_then(|family| system.find_installed_font(family));
    let family = configured.unwrap_or_else(|| {
        if system.has_installed_font("Menlo") {
            "Menlo".into()
        } else {
            settings::MONOSPACE.into()
        }
    });
    let mut face = font(family);
    let enable = u32::from(prefs.flag(settings::LIGATURES));
    face.features = FontFeatures(Arc::new(vec![
        ("calt".into(), enable),
        ("liga".into(), enable),
    ]));
    let style = prefs.text(settings::FONT_STYLE);
    if let Some((weight, slant)) = settings::style_for(&face.family, style) {
        face.weight = weight;
        face.style = slant;
    }
    let mut families: Vec<_> = prefs
        .value(settings::FALLBACK_FONTS)
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|value| system.find_installed_font(value.as_str()?))
        .collect();
    for fallback in [settings::SYMBOLS, settings::TERMINAL_SYMBOLS] {
        if !families.iter().any(|family| family == fallback) {
            families.push(fallback.into());
        }
    }
    face.fallbacks = Some(gpui::FontFallbacks(Arc::new(families)));
    face
}

fn display_color(color: u32, display_p3: bool) -> u32 {
    if display_p3 {
        colors::p3_to_srgb(color)
    } else {
        color
    }
}

fn color(c: RgbColor) -> u32 {
    u32::from_be_bytes([0, c.r, c.g, c.b])
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CellStyle {
    foreground: u32,
    background: u32,
    bold: bool,
    italic: bool,
    underline: Underline,
    underline_color: Option<u32>,
    strike: bool,
    overline: bool,
    hidden: bool,
    bright_fg: Option<u32>,
    extended_fg: bool,
    selected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ShapingStyle {
    foreground: u32,
    bold: bool,
    italic: bool,
    underline: Underline,
    underline_color: Option<u32>,
    strike: bool,
}

impl From<CellStyle> for ShapingStyle {
    fn from(style: CellStyle) -> Self {
        Self {
            foreground: style.foreground,
            bold: style.bold,
            italic: style.italic,
            underline: style.underline,
            underline_color: style.underline_color,
            strike: style.strike,
        }
    }
}

#[derive(Debug)]
struct Cell {
    end: usize, // UTF-8 offset in the row's shared string
    wide: CellWide,
    empty: bool,
    style: CellStyle,
}

#[derive(Default, Debug)]
pub(crate) struct GridRow {
    links: Vec<(Range<u16>, String)>,
    selection: Option<(u16, u16)>,
    text: String,
    cells: Vec<Cell>,
    // Everything after this column is already painted by the viewport's background fill.
    painted_columns: usize,
    has_background: bool,
    soft_wrap: bool,
    shapes: Mutex<RowShapes>,
}

#[derive(Debug, Default)]
struct RowShapes {
    font: Option<Font>,
    metrics: Option<CellMetrics>,
    synthesize: bool,
    font_revision: u64,
    face_overrides: [Option<(gpui::FontWeight, gpui::FontStyle)>; 3],
    runs: HashMap<(usize, usize, ShapingStyle), (gpui::ShapedLine, bool, bool)>,
}

#[derive(Clone, Debug)]
pub(crate) struct RenderConfig {
    face_overrides: [Option<(gpui::FontWeight, gpui::FontStyle)>; 3],
    selection_bg: settings::SelectionColor,
    selection_fg: settings::SelectionColor,
    bold_bright_light: bool,
    bold_bright_dark: bool,
    cursor_thickness: f32,
    cursor_rounded: bool,
    pub(crate) cursor_smooth: bool,
    prefer_palette: bool,
    contrast: bool,
    display_p3: bool,
    rounded: bool,
    ligatures: bool,
    antialias: bool,
    synthesize: bool,
    shader: String,
    bold: bool,
    italic: bool,
    padding_color: String,
    pub(crate) copy_animation: bool,
    pub(crate) cursor_shaders: bool,
}

impl RenderConfig {
    pub(crate) fn read(prefs: &Preferences) -> Self {
        let prefer_palette = prefs.flag(settings::PALETTE);
        let weight = prefs.text(settings::BOLD_ITALIC);
        Self {
            selection_bg: settings::SelectionColor::read(
                prefs,
                settings::KEEP_CELL_BG,
                settings::SELECTION_BG,
            ),
            selection_fg: settings::SelectionColor::read(
                prefs,
                settings::KEEP_CELL_FG,
                settings::SELECTION_FG,
            ),
            face_overrides: [
                settings::FONT_BOLD,
                settings::FONT_ITALIC,
                settings::FONT_BOLD_ITALIC,
            ]
            .map(|id| settings::style_for(settings::selected_family(prefs), prefs.text(id))),
            bold_bright_light: matches!(
                prefs.text(settings::BOLD_BRIGHT),
                "always" | "light_themes"
            ),
            bold_bright_dark: matches!(prefs.text(settings::BOLD_BRIGHT), "always" | "dark_themes"),
            cursor_thickness: prefs.text(settings::CURSOR_THICKNESS).parse().unwrap_or(1.),
            cursor_rounded: prefs.flag(settings::CURSOR_ROUNDED),
            cursor_smooth: prefs.flag(settings::CURSOR_SMOOTH),
            prefer_palette,
            contrast: prefer_palette || prefs.flag(settings::CONTRAST),
            display_p3: prefs.flag(settings::DISPLAY_P3),
            rounded: prefs.flag(settings::SELECTION_CORNERS),
            ligatures: prefs.flag(settings::LIGATURES),
            antialias: prefs.flag(settings::SMOOTHING),
            synthesize: prefs.flag(settings::SYNTHESIZE),
            shader: prefs.text(settings::SHADER).to_owned(),
            bold: matches!(weight, "both" | "boldOnly"),
            italic: matches!(weight, "both" | "italicOnly"),
            padding_color: prefs
                .text(crate::settings::options::appearance::PADDING_COLOR)
                .to_owned(),
            copy_animation: prefs.flag(settings::COPY_ANIMATION),
            cursor_shaders: prefs.flag(settings::CURSOR_SHADERS),
        }
    }
}

impl CellStyle {
    fn default_for(colors: &Colors) -> Self {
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
            selected: false,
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
            selected: false,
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

pub(crate) fn hyperlink_at(grid: &GridRef<'_>) -> Option<String> {
    std::str::from_utf8(HyperlinkBuffer::new().read(grid)?)
        .ok()
        .map(str::to_owned)
}

impl GridRow {
    #[allow(clippy::too_many_arguments)]
    fn capture(
        iter: &mut CellIterator,
        uri_buffer: &mut HyperlinkBuffer,
        style_cache: &mut Vec<(ghostty_vt::style::Id, CellStyle)>,
        row: &RowIteration<'_>,
        cols: u16,
        colors: &Colors,
        default_style: CellStyle,
        selection: Option<(u16, u16)>,
        terminal: &Terminal,
        y: u16,
    ) -> Result<Self> {
        let mut links: Vec<(Range<u16>, String)> = Vec::new();
        let mut text = String::with_capacity(cols.into());
        let mut cells = Vec::with_capacity(cols.into());
        let mut painted_columns = 0;
        let mut has_background = false;
        let raw_row = row.raw_row()?;
        let row_has_links = raw_row.has_hyperlink()?;
        let row_styled = raw_row.is_styled()?;
        let default_background = default_style.background;
        style_cache.clear();
        let raw_cells = row.raw_cells()?;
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
        Ok(Self {
            links,
            text,
            cells,
            painted_columns,
            has_background,
            soft_wrap: raw_row.is_wrapped()?,
            selection,
            shapes: Mutex::default(),
        })
    }

    fn text_at(&self, cols: Range<usize>) -> &str {
        let offset = |col: usize| col.checked_sub(1).map_or(0, |i| self.cells[i].end);
        &self.text[offset(cols.start)..offset(cols.end)]
    }

    fn single_ascii(&self, col: usize) -> bool {
        self.cells[col].wide == CellWide::Narrow && self.text_at(col..col + 1).len() == 1
    }
}

/// Created and kept on the thread that owns the Ghostty terminal. Only GridFrame crosses threads.
pub struct GridRenderer {
    state: RenderState,
    rows: RowIterator,
    cells: CellIterator,
    images: images::Images,
    uri_buffer: HyperlinkBuffer,
    style_cache: Vec<(ghostty_vt::style::Id, CellStyle)>,
    previous: Vec<Arc<GridRow>>,
    previous_ids: Vec<RowId>,
    previous_lookup: HashMap<RowId, Arc<GridRow>>,
    previous_cols: u16,
    previous_colors: Option<Colors>,
    previous_screen: Option<Screen>,
    previous_scrollbar: Option<(u64, u64, u64)>,
    pre_dirty: Vec<bool>,
    collect_pre_dirty: bool,
    scroll_state: Option<RenderState>,
}

impl GridRenderer {
    pub fn new() -> Result<Self> {
        Ok(Self {
            state: RenderState::new()?,
            rows: RowIterator::new()?,
            cells: CellIterator::new()?,
            images: images::Images::new()?,
            uri_buffer: HyperlinkBuffer::new(),
            style_cache: Vec::new(),
            previous: Vec::new(),
            previous_ids: Vec::new(),
            previous_lookup: HashMap::new(),
            previous_cols: 0,
            previous_colors: None,
            previous_screen: None,
            previous_scrollbar: None,
            pre_dirty: Vec::new(),
            collect_pre_dirty: false,
            scroll_state: None,
        })
    }

    pub(crate) fn capture_scroll_edge(
        &mut self,
        terminal: &Terminal,
        direction: isize,
    ) -> Result<Option<Arc<GridRow>>> {
        let state = match &mut self.scroll_state {
            Some(state) => state,
            slot @ None => slot.insert(RenderState::new()?),
        };
        let snapshot = state.update(terminal)?;
        let cols = snapshot.cols()?;
        let rows = snapshot.rows()?;
        if rows == 0 {
            return Ok(None);
        }
        let y = if direction < 0 { 0 } else { rows - 1 };
        let colors = snapshot.colors()?;
        let default_style = CellStyle::default_for(&colors);
        let mut iter = self.rows.update(&snapshot)?;
        for index in 0..=y {
            let Some(row) = iter.next() else {
                return Ok(None);
            };
            if index == y {
                let selection = row.selection()?.map(|s| (s.start_x, s.end_x));
                return Ok(Some(Arc::new(GridRow::capture(
                    &mut self.cells,
                    &mut self.uri_buffer,
                    &mut self.style_cache,
                    row,
                    cols,
                    &colors,
                    default_style,
                    selection,
                    terminal,
                    y,
                )?)));
            }
        }
        Ok(None)
    }

    pub fn clear_cache(&mut self) {
        self.previous.clear();
        self.previous_ids.clear();
        self.previous_lookup.clear();
        self.previous_cols = 0;
        self.previous_colors = None;
        self.previous_screen = None;
        self.previous_scrollbar = None;
        self.pre_dirty.clear();
        self.collect_pre_dirty = false;
        self.images.clear_cache();
    }

    pub fn capture(&mut self, terminal: &Terminal) -> Result<GridFrame> {
        let screen = terminal.active_screen()?;
        let scrollbar = terminal.scrollbar()?;
        let scrollbar_key = (scrollbar.total, scrollbar.offset, scrollbar.len);
        let want_pre_dirty = !self.previous.is_empty()
            && self.previous_screen == Some(screen)
            && (self.previous_scrollbar != Some(scrollbar_key) || self.collect_pre_dirty);
        self.pre_dirty.clear();
        if want_pre_dirty {
            use ghostty_vt::terminal::{Point, PointCoordinate};
            let rows_now = terminal.rows()?;
            self.pre_dirty.reserve(usize::from(rows_now));
            for y in 0..u32::from(rows_now) {
                let dirty = terminal
                    .grid_ref(Point::Viewport(PointCoordinate { x: 0, y }))?
                    .row()?
                    .is_dirty()?;
                self.pre_dirty.push(dirty);
            }
        }
        let snapshot = self.state.update(terminal)?;
        let cols = snapshot.cols()?;
        let rows = snapshot.rows()?;
        let colors = snapshot.colors()?;
        let default_style = CellStyle::default_for(&colors);
        let can_reuse = self.previous_cols == cols
            && self.previous_screen == Some(screen)
            && self.previous_colors.as_ref() == Some(&colors);
        let dirty = snapshot.dirty()?;
        let rebuild =
            !can_reuse || self.previous.len() != usize::from(rows) || dirty == Dirty::Full;
        self.collect_pre_dirty =
            dirty == Dirty::Full && self.previous_scrollbar == Some(scrollbar_key) && can_reuse;
        let mut iter = self.rows.update(&snapshot)?;
        if rebuild {
            self.previous_lookup.clear();
            let check_reuse = can_reuse && self.pre_dirty.len() == usize::from(rows);
            if check_reuse {
                for (id, row) in self.previous_ids.drain(..).zip(self.previous.drain(..)) {
                    if !id.is_none() {
                        self.previous_lookup.insert(id, row);
                    }
                }
            } else {
                self.previous_ids.clear();
                self.previous.clear();
            }
            let mut lines = Vec::with_capacity(rows.into());
            let mut ids = Vec::with_capacity(rows.into());
            while let Some(row) = iter.next() {
                let y = lines.len();
                let id = row.id()?;
                let selection = row.selection()?.map(|s| (s.start_x, s.end_x));
                let reused = if check_reuse
                    && !id.is_none()
                    && !self.pre_dirty[y]
                    && let Some(cached) = self.previous_lookup.get(&id)
                    && cached.selection == selection
                {
                    Some(Arc::clone(cached))
                } else {
                    None
                };
                let captured = match reused {
                    Some(cached) => cached,
                    None => Arc::new(GridRow::capture(
                        &mut self.cells,
                        &mut self.uri_buffer,
                        &mut self.style_cache,
                        row,
                        cols,
                        &colors,
                        default_style,
                        selection,
                        terminal,
                        y as u16,
                    )?),
                };
                lines.push(captured);
                ids.push(id);
            }
            self.previous_lookup.clear();
            self.previous = lines;
            self.previous_ids = ids;
        } else {
            while let Some((y, row)) = iter.next_dirty() {
                let selection = row.selection()?.map(|s| (s.start_x, s.end_x));
                let id = row.id()?;
                self.previous[usize::from(y)] = Arc::new(GridRow::capture(
                    &mut self.cells,
                    &mut self.uri_buffer,
                    &mut self.style_cache,
                    row,
                    cols,
                    &colors,
                    default_style,
                    selection,
                    terminal,
                    y,
                )?);
                self.previous_ids[usize::from(y)] = id;
            }
        }
        let cursor = snapshot.cursor()?;
        let mouse_motion = terminal.mode(Mode::ANY_MOUSE)?;
        let alternate_screen = screen == Screen::Alternate;
        let frame = GridFrame {
            scrollbar,
            images: self
                .images
                .capture(terminal, &snapshot, cols, rows, alternate_screen)
                .unwrap_or_default(),
            overscan: None,
            scroll_fraction: 0.,
            find: FindMarks::default(),
            copy_rows: Default::default(),
            cols,
            rows,
            lines: Arc::from(self.previous.as_slice()),
            background: color(colors.background),
            foreground: color(colors.foreground),
            palette: std::array::from_fn(|i| color(colors.palette[i])),
            cursor_color: color(colors.cursor.unwrap_or(colors.foreground)),
            cursor_style: cursor.visual_style,
            cursor_visible: cursor.visible,
            cursor_blinking: cursor.visible && cursor.blinking && cursor.viewport.is_some(),
            cursor: cursor.viewport.map(|v| GridPoint {
                row: v.y,
                col: v.x.saturating_sub(u16::from(v.at_wide_tail)),
            }),
            mouse_reporting: terminal.is_mouse_tracking()?,
            mouse_motion,
            mouse_drag: mouse_motion || terminal.mode(Mode::BUTTON_MOUSE)?,
            alternate_screen,
            alternate_scroll: alternate_screen && terminal.mode(Mode::ALT_SCROLL)?,
        };
        snapshot.clean()?;
        self.previous_colors = Some(colors);
        self.previous_cols = cols;
        self.previous_screen = Some(screen);
        self.previous_scrollbar = Some(scrollbar_key);
        Ok(frame)
    }
}

#[derive(Clone, Debug)]
pub struct GridFrame {
    pub(super) scrollbar: Scrollbar,
    images: images::ImageFrame,
    overscan: Option<Arc<GridRow>>,
    pub scroll_fraction: f32,
    pub find: FindMarks,
    copy_rows: Vec<(GridPoint, GridPoint)>,
    pub cols: u16,
    pub rows: u16,
    pub mouse_reporting: bool,
    pub mouse_motion: bool,
    pub mouse_drag: bool,
    pub alternate_scroll: bool,
    pub(crate) alternate_screen: bool,
    /// The IME anchor stays valid when an application hides the painted cursor.
    pub cursor: Option<GridPoint>,
    cursor_style: CursorVisualStyle,
    cursor_visible: bool,
    pub cursor_blinking: bool,
    cursor_color: u32,
    pub(crate) background: u32,
    pub(super) foreground: u32,
    palette: [u32; 16],
    lines: Arc<[Arc<GridRow>]>,
}

pub(crate) struct AccessibleRow {
    pub text: String,
    pub lengths: Vec<u8>,
    pub columns: Vec<u16>,
}

/// Geometry supplied by the pane card. Standalone terminals use zero insets.
#[derive(Clone, Copy, Default, PartialEq)]
pub(crate) struct PaneSurface {
    pub padding_x: Pixels,
    pub top: Pixels,
    pub bottom: Pixels,
    pub top_radius: Pixels,
    pub bottom_radius: Pixels,
    pub theme_background: u32,
    pub fade: Option<(u32, f32)>,
}

impl PaneSurface {
    pub fn viewport(self, body: Bounds<Pixels>) -> Bounds<Pixels> {
        let x = self.padding_x.min(body.size.width / 2.);
        let top = self.top.min(body.size.height);
        let bottom = self.bottom.min(body.size.height - top);
        Bounds::from_corners(
            point(body.left() + x, body.top() + top),
            point(body.right() - x, body.bottom() - bottom),
        )
    }

    fn empty_area(self, body: Bounds<Pixels>) -> BackgroundArea {
        BackgroundArea {
            body,
            viewport: self.viewport(body),
            cells: Bounds::default(),
            extend: false,
            fade: self.fade,
            padding_color: None,
            corners: gpui::Corners {
                top_left: self.top_radius,
                top_right: self.top_radius,
                bottom_left: self.bottom_radius,
                bottom_right: self.bottom_radius,
            }
            .clamp_radii_for_quad_size(body.size),
        }
    }

    pub(super) fn paint_empty(self, body: Bounds<Pixels>, window: &mut Window, cx: &App) {
        let area = self.empty_area(body);
        let color = display_color(
            crate::config::theme::current(window, cx).background_color(),
            cx.global::<Preferences>().flag(settings::DISPLAY_P3),
        );
        area.base_quads(color, pane_alpha(window, cx), |quad| {
            area.quad(window, quad)
        });
    }
}

fn pane_alpha(window: &Window, cx: &App) -> u8 {
    crate::config::theme::appearance::alpha(crate::quick_terminal::opacity(window, true, cx))
}

struct PaintRow<'a> {
    row: &'a GridRow,
    y: i32,
    row_number: u16,
    cursor_on_row: bool,
    row_has_marks: bool,
    copied: Option<(GridPoint, GridPoint)>,
    columns: usize,
}

impl PaintRow<'_> {
    fn selected_at(&self, p: GridPoint, selection: Option<(GridPoint, GridPoint)>) -> bool {
        self.row
            .selection
            .is_some_and(|(a, b)| (a..=b).contains(&p.col))
            || selection.is_some_and(|(a, b)| (a..=b).contains(&p))
            || self.copied.is_some_and(|(a, b)| (a..=b).contains(&p))
    }
}

struct BackgroundArea {
    body: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    cells: Bounds<Pixels>,
    corners: gpui::Corners<Pixels>,
    extend: bool,
    fade: Option<(u32, f32)>,
    padding_color: Option<u32>,
}

impl BackgroundArea {
    fn base_quads(&self, color: u32, alpha: u8, mut emit: impl FnMut(gpui::PaintQuad)) {
        if alpha == 255 || self.cells.is_empty() {
            self.fill(self.body, color, alpha, emit);
        } else if !self.extend {
            // Glass rows supply their own background. Only fill the uncovered margins.
            paint_outside(self.body, self.cells, |rect| {
                self.fill(rect, color, alpha, &mut emit)
            });
        }
    }

    fn fill(
        &self,
        rect: Bounds<Pixels>,
        color: u32,
        alpha: u8,
        mut emit: impl FnMut(gpui::PaintQuad),
    ) {
        let draw =
            |rect: Bounds<Pixels>, color| fill(rect, gpui::rgba((color << 8) | u32::from(alpha)));
        if self.fade.is_none() && self.padding_color.is_none() {
            emit(draw(rect, color));
            return;
        }
        let inner = rect.intersect(&self.viewport);
        if inner != rect {
            let mut padding = self.padding_color.unwrap_or(color);
            if let Some((panel, weight)) = self.fade {
                padding = crate::workspace::workspace_ui::blend_surface(padding, panel, weight);
            }
            paint_outside(rect, self.viewport, |part| emit(draw(part, padding)));
            if !inner.is_empty() {
                emit(draw(inner, color));
            }
        } else {
            emit(draw(rect, color));
        }
    }

    fn corner_mask(&self, quad: &mut gpui::PaintQuad) -> Option<ContentMask<Pixels>> {
        let r = quad.bounds;
        let top = self.corners.top_left;
        let bottom = self.corners.bottom_left;
        let near_side =
            |radius| r.left() < self.body.left() + radius || r.right() > self.body.right() - radius;
        if (r.top() < self.body.top() + top && near_side(top))
            || (r.bottom() > self.body.bottom() - bottom && near_side(bottom))
        {
            // A selection or block cursor already has its own rounded outline.
            if quad.corner_radii != gpui::Corners::default() {
                return None;
            }
            // Clip a single pane-sized radius to the run, even for a partial
            // scroll row shorter than the radius.
            quad.bounds = self.body;
            quad.corner_radii = self.corners;
            Some(ContentMask { bounds: r })
        } else {
            None
        }
    }

    fn quad(&self, window: &mut Window, mut quad: gpui::PaintQuad) {
        let mask = self.corner_mask(&mut quad);
        window.with_content_mask(mask, |window| window.paint_quad(quad));
    }
}

// Disjoint fills keep translucent surfaces at a single layer of opacity.
fn paint_outside(
    outer: Bounds<Pixels>,
    inner: Bounds<Pixels>,
    mut paint: impl FnMut(Bounds<Pixels>),
) {
    let middle = outer.intersect(&inner);
    if middle.is_empty() {
        paint(outer);
        return;
    }
    let mut strip = |left, top, right, bottom| {
        if left < right && top < bottom {
            paint(Bounds::from_corners(point(left, top), point(right, bottom)));
        }
    };
    strip(outer.left(), outer.top(), outer.right(), middle.top());
    strip(outer.left(), middle.bottom(), outer.right(), outer.bottom());
    strip(outer.left(), middle.top(), middle.left(), middle.bottom());
    strip(middle.right(), middle.top(), outer.right(), middle.bottom());
}

#[derive(Clone, Copy)]
pub struct Overlay<'a> {
    pub font: &'a Font,
    pub cursor_on: bool,
    pub forced_cursor: Option<CursorVisualStyle>,
    pub selection: Option<(GridPoint, GridPoint)>,
    pub preedit: &'a str,
    pub theme: &'a crate::config::theme::Theme,
    pub config: &'a RenderConfig,
    pub copy_flash: Option<f32>,
    pub trail: Option<(GridPoint, f32)>,
    pub moving_cursor: Option<(GridPoint, f32)>,
    pub vertical_offset: Pixels,
    pub(crate) surface: PaneSurface,
}

#[derive(Clone, Debug, Default)]
pub struct FindMarks {
    pub count: usize,
    pub selected: Option<(GridPoint, GridPoint)>,
    pub visible: Arc<[(GridPoint, GridPoint)]>,
}

impl FindMarks {
    fn color_at(&self, point: GridPoint) -> Option<u32> {
        if self.selected.is_some_and(|(a, b)| (a..=b).contains(&point)) {
            return Some(0xffb453);
        }
        let i = self.visible.partition_point(|(start, _)| *start <= point);
        (i > 0 && point <= self.visible[i - 1].1).then_some(0xffdf8b)
    }
}

impl GridFrame {
    pub(crate) fn for_saved_screen(&self) -> Self {
        Self {
            images: images::ImageFrame::default(),
            ..self.clone()
        }
    }

    pub(super) fn at_live_edge(&self) -> bool {
        self.scrollbar.offset >= self.scrollbar.total.saturating_sub(self.scrollbar.len)
    }

    pub(crate) fn accessibility_rows(
        &self,
        selection: Option<(GridPoint, GridPoint)>,
    ) -> impl Iterator<Item = AccessibleRow> + '_ {
        use unicode_segmentation::UnicodeSegmentation;
        self.lines.iter().enumerate().map(move |(index, row)| {
            let needed = [
                self.cursor,
                selection.map(|(start, _)| start),
                selection.map(|(_, end)| end),
            ]
            .into_iter()
            .flatten()
            .filter(|point| usize::from(point.row) == index)
            .map(|point| usize::from(point.col) + 1)
            .max()
            .unwrap_or_default();
            let occupied = row
                .cells
                .iter()
                .rposition(|cell| !cell.empty)
                .map_or(0, |last| last + 1);
            let width = if row.soft_wrap {
                row.cells.len()
            } else {
                occupied.max(needed).min(row.cells.len())
            };
            let mut line = AccessibleRow {
                text: row.text_at(0..width).to_owned(),
                lengths: Vec::with_capacity(width + 1),
                columns: Vec::with_capacity(width + 1),
            };
            for col in 0..width {
                for grapheme in row.text_at(col..col + 1).graphemes(true) {
                    if let Ok(length) = u8::try_from(grapheme.len()) {
                        line.lengths.push(length);
                        line.columns.push(col as u16);
                    } else {
                        for scalar in grapheme.chars() {
                            line.lengths.push(scalar.len_utf8() as u8);
                            line.columns.push(col as u16);
                        }
                    }
                }
            }
            if !row.soft_wrap || line.text.is_empty() {
                line.text.push('\n');
                line.lengths.push(1);
                line.columns.push(width as u16);
            }
            line
        })
    }

    pub(crate) fn release_images(&self, window: &mut Window) {
        images::ImageFrame::default().release_previous(&self.images, window);
    }

    pub(crate) fn replace_images(&self, previous: &Self, window: &mut Window) {
        self.images.release_previous(&previous.images, window);
    }

    /// Retain the row just beyond the viewport when composing a fractional scroll.
    pub(crate) fn add_scroll_edge(&mut self, row: Option<Arc<GridRow>>, fraction: f32) {
        self.overscan = row;
        self.scroll_fraction = fraction;
    }
    pub(crate) fn visible_links(&self) -> Vec<String> {
        let mut result = Vec::new();
        for row in self.lines.iter() {
            for (_, uri) in &row.links {
                if !result.contains(uri) {
                    result.push(uri.clone());
                }
            }
        }
        if self.cols > 0 && self.rows > 0 {
            let text = self.selected_text(
                GridPoint { row: 0, col: 0 },
                GridPoint {
                    row: self.rows - 1,
                    col: self.cols - 1,
                },
            );
            for item in crate::terminal::preview::screen_tokens(&text) {
                if !result.contains(&item) {
                    result.push(item);
                }
            }
        }
        result
    }

    fn logical_line_rows(&self, row: usize) -> Range<usize> {
        let mut start = row;
        while start > 0 && self.lines[start - 1].soft_wrap {
            start -= 1;
        }
        let mut end = row + 1;
        while end < self.lines.len() && self.lines[end - 1].soft_wrap {
            end += 1;
        }
        start..end
    }

    pub(crate) fn selectable_unit(
        &self,
        point: GridPoint,
        clicks: usize,
    ) -> Option<MouseSelectionUnit> {
        self.cell_at(point)?;
        match clicks {
            2 if !self.selected_text(point, point).is_empty() => Some(MouseSelectionUnit::Word),
            3 if self.lines[self.logical_line_rows(usize::from(point.row))]
                .iter()
                .any(|row| !row.text.trim_matches([' ', '\t']).is_empty()) =>
            {
                Some(MouseSelectionUnit::Line)
            }
            _ => None,
        }
    }

    pub(crate) fn links_at(&self, point: GridPoint) -> Vec<String> {
        let Some(row) = self.lines.get(usize::from(point.row)) else {
            return Vec::new();
        };
        if let Some((_, url)) = row
            .links
            .iter()
            .find(|(range, _)| range.contains(&point.col))
        {
            return vec![url.clone()];
        }
        let mut col = usize::from(point.col);
        let Some(cell) = row.cells.get(col) else {
            return Vec::new();
        };
        if cell.wide == CellWide::SpacerTail {
            col = col.saturating_sub(1);
        }
        let y = usize::from(point.row);
        let visual_rows = self.logical_line_rows(y);
        let mut line = String::new();
        for previous in &self.lines[visual_rows.start..y] {
            line.push_str(&previous.text);
        }
        let i = line.len() + row.text_at(0..col).len();
        for next in &self.lines[y..visual_rows.end] {
            line.push_str(&next.text);
        }
        crate::terminal::preview::links_at(&line, i)
    }
    fn extends_background(&self, mode: &str) -> bool {
        mode == "always" || (mode == "automatic" && self.alternate_screen)
    }

    pub(crate) fn program_header_color(&self, prefs: &Preferences) -> Option<u32> {
        use crate::settings::options::appearance::{PADDING_COLOR, PROGRAM_HEADER};
        if !prefs.flag(PROGRAM_HEADER) || !self.extends_background(prefs.text(PADDING_COLOR)) {
            return None;
        }
        let color = self
            .lines
            .first()?
            .cells
            .get(usize::from(self.cols.saturating_sub(1)) / 2)?
            .style
            .background;
        Some(display_color(color, prefs.flag(settings::DISPLAY_P3)))
    }

    fn background_area(
        &self,
        body: Bounds<Pixels>,
        surface: PaneSurface,
        metrics: CellMetrics,
        vertical_offset: Pixels,
        config: &RenderConfig,
    ) -> BackgroundArea {
        let mut area = surface.empty_area(body);
        let viewport = area.viewport;
        let origin = viewport.top() + vertical_offset;
        let before = usize::from(self.overscan.is_some() && self.scroll_fraction < 0.);
        let after = usize::from(self.overscan.is_some() && self.scroll_fraction > 0.);
        area.cells = Bounds::from_corners(
            point(viewport.left(), origin - metrics.height * before),
            point(
                viewport.left() + metrics.width * usize::from(self.cols),
                origin + metrics.height * (self.lines.len() + after),
            ),
        )
        .intersect(&viewport);
        let mode = config.padding_color.as_str();
        area.extend = self.extends_background(mode);
        // Matching padding can share the grid's already converted base fill.
        if mode == "off" && surface.theme_background != self.background {
            area.padding_color = Some(display_color(surface.theme_background, config.display_p3));
        }
        area
    }

    fn cell_at(&self, pos: GridPoint) -> Option<&Cell> {
        self.lines
            .get(usize::from(pos.row))?
            .cells
            .get(usize::from(pos.col))
    }

    fn endpoints(&self, a: GridPoint, b: GridPoint) -> (GridPoint, GridPoint) {
        let clamp = |p: GridPoint| GridPoint {
            col: p.col.min(self.cols.saturating_sub(1)),
            row: p.row.min(self.rows.saturating_sub(1)),
        };
        let (a, b) = (clamp(a), clamp(b));
        let (mut start, mut end) = (a.min(b), a.max(b));
        if self
            .cell_at(start)
            .is_some_and(|cell| cell.wide == CellWide::SpacerTail)
        {
            start.col = start.col.saturating_sub(1);
        }
        if self
            .cell_at(end)
            .is_some_and(|cell| cell.wide == CellWide::Wide)
        {
            end.col = end.col.saturating_add(1).min(self.cols.saturating_sub(1));
        }
        (start, end)
    }

    pub(crate) fn set_copy_overlay(
        &mut self,
        cursor: GridPoint,
        ranges: Vec<(GridPoint, GridPoint)>,
    ) {
        self.copy_rows = ranges;
        self.cursor = Some(cursor);
        self.cursor_style = CursorVisualStyle::Block;
        self.cursor_visible = true;
    }

    fn selected_rows(&self, a: GridPoint, b: GridPoint) -> impl Iterator<Item = (&str, bool)> {
        let (start, end) = self.endpoints(a, b);
        (start.row..=end.row).map_while(move |y| {
            let row = self.lines.get(usize::from(y))?;
            let last = if y == end.row {
                (usize::from(end.col) + 1).min(row.cells.len())
            } else {
                row.cells.len()
            };
            let first = if y == start.row {
                usize::from(start.col).min(last)
            } else {
                0
            };
            // Stop at the last occupied cell to avoid copying screen padding. Keep typed spaces.
            let occupied = row.cells[first..last]
                .iter()
                .rposition(|c| !c.empty)
                .map_or(first, |last| first + last + 1);
            let limit = if row.soft_wrap && y < end.row {
                last
            } else {
                occupied
            };
            Some((row.text_at(first..limit), y < end.row && !row.soft_wrap))
        })
    }

    pub(super) fn preserves_selection(&self, previous: &Self, a: GridPoint, b: GridPoint) -> bool {
        self.alternate_screen == previous.alternate_screen
            && self.cell_at(a).is_some()
            && self.cell_at(b).is_some()
            && self.selected_rows(a, b).eq(previous.selected_rows(a, b))
    }

    pub fn selected_text(&self, a: GridPoint, b: GridPoint) -> String {
        let mut result = String::new();
        for (text, newline) in self.selected_rows(a, b) {
            result.push_str(text);
            if newline {
                result.push('\n');
            }
        }
        result
    }

    fn paint_rows(
        &self,
        viewport: Bounds<Pixels>,
        metrics: CellMetrics,
        overlay: Overlay<'_>,
        full_row: bool,
    ) -> impl Iterator<Item = PaintRow<'_>> {
        let before = self.overscan.as_ref().filter(|_| self.scroll_fraction < 0.);
        let after = self.overscan.as_ref().filter(|_| self.scroll_fraction > 0.);
        let has_marks = overlay.selection.is_some()
            || !self.copy_rows.is_empty()
            || !self.find.visible.is_empty()
            || self.find.selected.is_some();
        let block_cursor = self.cursor.filter(|_| {
            self.cursor_visible
                && overlay.cursor_on
                && overlay.forced_cursor.unwrap_or(self.cursor_style) == CursorVisualStyle::Block
        });
        let block_at_cell = block_cursor.is_some() && overlay.moving_cursor.is_none();
        // A fractional scroll can expose one more row of the old frame during resize.
        let visible_rows =
            ((viewport.size.height - overlay.vertical_offset) / metrics.height).ceil() as usize;
        let visible_cols = (viewport.size.width / metrics.width).ceil() as usize;
        before
            .into_iter()
            .chain(self.lines.iter().chain(after).take(visible_rows))
            .enumerate()
            .map(move |(index, row)| {
                let y = index as i32 - i32::from(before.is_some());
                let row_number = u16::try_from(y).unwrap_or(u16::MAX);
                let cursor_on_row =
                    block_at_cell && self.cursor.is_some_and(|cursor| i32::from(cursor.row) == y);
                let row_has_marks = has_marks || row.selection.is_some() || cursor_on_row;
                let copied = if self.copy_rows.is_empty() {
                    None
                } else {
                    self.copy_rows
                        .binary_search_by_key(&row_number, |(a, _)| a.row)
                        .ok()
                        .map(|index| self.copy_rows[index])
                };
                let mut columns = row.cells.len().min(visible_cols);
                if !full_row && !has_marks && row.selection.is_none() {
                    let cursor_end = block_cursor
                        .filter(|p| i32::from(p.row) == y)
                        .map_or(0, |p| usize::from(p.col) + 1);
                    columns = columns.min(row.painted_columns.max(cursor_end));
                }
                PaintRow {
                    columns,
                    row,
                    y,
                    row_number,
                    cursor_on_row,
                    row_has_marks,
                    copied,
                }
            })
    }

    fn selection_colors(&self, overlay: Overlay<'_>) -> (Option<u32>, Option<u32>) {
        let (bg, fg) = if self.background == overlay.theme.background_color() {
            overlay.theme.selection()
        } else {
            (self.foreground, self.background)
        };
        (
            overlay.config.selection_bg.override_for(bg),
            overlay.config.selection_fg.override_for(fg),
        )
    }

    // Pass 1: merge by background only. The caller submits the quads directly
    // to one GPUI layer; no row scan or buffer is needed for the margins.
    fn background_quads(
        &self,
        area: &BackgroundArea,
        metrics: CellMetrics,
        overlay: Overlay<'_>,
        background_alpha: u8,
        mut emit: impl FnMut(gpui::PaintQuad),
    ) {
        let origin_y = area.viewport.top() + overlay.vertical_offset;
        let device = |color| display_color(color, overlay.config.display_p3);
        let (selection_bg, selection_fg) = self.selection_colors(overlay);
        let device_selection_bg = selection_bg.map(device);
        let device_cursor_color = device(self.cursor_color);
        let selection = overlay.selection.map(|(a, b)| self.endpoints(a, b));
        let has_find = !self.find.visible.is_empty() || self.find.selected.is_some();
        let rounded = overlay.config.rounded;
        let background = device(self.background);
        let translucent = background_alpha < 255;
        for entry in self.paint_rows(area.viewport, metrics, overlay, translucent) {
            let row = entry.row;
            if !translucent && !entry.row_has_marks && !row.has_background {
                continue;
            }
            let columns = entry.columns;
            if columns == 0 {
                continue;
            }
            // Use the same two row boundaries for adjacent runs, even
            // at fractional line heights and during smooth scrolling.
            let row_y = |y: i32| origin_y + metrics.height * y as f32;
            let top = row_y(entry.y).max(area.cells.top());
            let bottom = row_y(entry.y + 1).min(area.cells.bottom());
            if top >= bottom {
                continue;
            }
            // Expand only raw runs touching a physical edge, never the last
            // non-blank column of a row shortened by the opaque fast path.
            let run = |col: usize, end: usize, extend: bool| {
                let x = |n| (area.viewport.left() + metrics.width * n).min(area.cells.right());
                let left = if extend && col == 0 {
                    area.body.left()
                } else {
                    x(col)
                };
                // The viewport can shrink before the replacement frame arrives.
                let right = x(end);
                let right = if extend && right == area.cells.right() {
                    area.body.right()
                } else {
                    right
                };
                let y0 = if extend && top == area.cells.top() {
                    area.body.top()
                } else {
                    top
                };
                let y1 = if extend && bottom == area.cells.bottom() {
                    area.body.bottom()
                } else {
                    bottom
                };
                Bounds::from_corners(point(left, y0), point(right, y1))
            };
            if translucent && !entry.row_has_marks && !row.has_background {
                area.fill(
                    run(0, columns, area.extend),
                    background,
                    background_alpha,
                    &mut emit,
                );
                continue;
            }
            let row_number = entry.row_number;
            let bg_at = |col: usize| {
                let p = GridPoint {
                    col: col as u16,
                    row: row_number,
                };
                let raw_bg = row.cells[col].style.background;
                let mut bg = device(raw_bg);
                let mut marked = false;
                let mut is_selected = false;
                let is_cursor = entry.cursor_on_row && self.cursor == Some(p);
                if entry.row_has_marks {
                    if entry.selected_at(p, selection) {
                        marked = true;
                        is_selected = true;
                        bg = if let Some(progress) = overlay.copy_flash {
                            let distance =
                                (col as f32 / f32::from(self.cols.max(1)) - progress).abs();
                            device(colors::blend(
                                selection_bg.unwrap_or(raw_bg),
                                selection_fg.unwrap_or(row.cells[col].style.foreground),
                                (1. - distance * 4.).clamp(0., 1.) * 0.55,
                            ))
                        } else {
                            device_selection_bg.unwrap_or(bg)
                        };
                    } else if has_find && let Some(found) = self.find.color_at(p) {
                        marked = true;
                        bg = device(found);
                    }
                    if is_cursor {
                        marked = true;
                        bg = device_cursor_color;
                    }
                }
                (bg, is_selected, is_cursor, marked.then_some(raw_bg))
            };
            let mut col = 0;
            let mut next_bg = None;
            while col < columns {
                let cell = &row.cells[col];
                if cell.wide == CellWide::SpacerTail {
                    col += 1;
                    continue;
                }
                let mut span = if cell.wide == CellWide::Wide { 2 } else { 1 };
                let current = next_bg.take().unwrap_or_else(|| bg_at(col));
                let (bg, is_selected, is_cursor, underlay) = current;
                let can_merge = !is_cursor && !(is_selected && overlay.copy_flash.is_some());
                if can_merge {
                    while col + span < columns {
                        let next_cell = &row.cells[col + span];
                        if next_cell.wide == CellWide::SpacerTail {
                            span += 1;
                            continue;
                        }
                        let next = bg_at(col + span);
                        if next != current {
                            next_bg = Some(next);
                            break;
                        }
                        span += if next_cell.wide == CellWide::Wide {
                            2
                        } else {
                            1
                        };
                    }
                }
                if let Some(raw) = underlay {
                    let rect = run(col, col + span, false);
                    let mut quad = fill(rect, rgb(bg));
                    if is_cursor && overlay.config.cursor_rounded {
                        quad.corner_radii = px(2.).into();
                    } else if rounded && is_selected {
                        let p = GridPoint {
                            row: row_number,
                            col: col as u16,
                        };
                        let left = if col == 0
                            || !entry.selected_at(
                                GridPoint {
                                    col: (col - 1) as u16,
                                    ..p
                                },
                                selection,
                            ) {
                            px(3.)
                        } else {
                            px(0.)
                        };
                        let right = if col + span >= columns
                            || !entry.selected_at(
                                GridPoint {
                                    col: (col + span) as u16,
                                    ..p
                                },
                                selection,
                            ) {
                            px(3.)
                        } else {
                            px(0.)
                        };
                        quad.corner_radii = gpui::Corners {
                            top_left: left,
                            bottom_left: left,
                            top_right: right,
                            bottom_right: right,
                        };
                    }
                    if translucent || raw != self.background {
                        let expanded = run(col, col + span, area.extend);
                        if quad.corner_radii != gpui::Corners::default() {
                            // Rounded overlays leave the cell background visible at their corners.
                            area.fill(expanded, device(raw), background_alpha, &mut emit);
                        } else if expanded != rect {
                            paint_outside(expanded, rect, |margin| {
                                area.fill(margin, device(raw), background_alpha, &mut emit);
                            });
                        }
                    }
                    emit(quad);
                } else if translucent || bg != background {
                    area.fill(
                        run(col, col + span, area.extend),
                        bg,
                        background_alpha,
                        &mut emit,
                    );
                }
                col = (col + span).min(row.cells.len());
            }
        }
    }

    pub fn paint(
        &self,
        bounds: Bounds<Pixels>,
        metrics: CellMetrics,
        overlay: Overlay<'_>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let selection = overlay.selection.map(|(a, b)| self.endpoints(a, b));
        let preedit = overlay.preedit;
        let cursor_style = overlay.forced_cursor.unwrap_or(self.cursor_style);
        let cursor_visible = self.cursor_visible && overlay.cursor_on;
        let bright = if overlay.theme.dark {
            overlay.config.bold_bright_dark
        } else {
            overlay.config.bold_bright_light
        };
        let using_local_theme = self.background == overlay.theme.background_color();
        let (selection_bg, selection_fg) = self.selection_colors(overlay);
        let RenderConfig {
            prefer_palette,
            contrast,
            display_p3,
            ligatures,
            antialias,
            synthesize,
            bold,
            italic,
            ref shader,
            ..
        } = *overlay.config;
        let device = |color| display_color(color, display_p3);
        let area = self.background_area(
            bounds,
            overlay.surface,
            metrics,
            overlay.vertical_offset,
            overlay.config,
        );
        let viewport = area.viewport;
        let bounds = Bounds::new(
            point(
                viewport.origin.x,
                viewport.origin.y + overlay.vertical_offset,
            ),
            viewport.size,
        );
        let scale = window.scale_factor();
        let background = device(self.background);
        let background_alpha = pane_alpha(window, cx);
        let image_origin = bounds.origin;
        window.paint_clipped_group(area.body, |window| {
            area.base_quads(background, background_alpha, |quad| area.quad(window, quad));
            window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
                self.images
                    .paint(ImageLayer::BelowBackground, image_origin, metrics, window);
            });
            window.paint_layer(area.body, |window| {
                self.background_quads(&area, metrics, overlay, background_alpha, |quad| {
                    area.quad(window, quad)
                });
            });
        });

        window.paint_clipped_group(viewport, |window| {
            let font_revision = window.text_system().font_database_revision();
            let mut faces = [None, None, None, None];
            let has_find = !self.find.visible.is_empty() || self.find.selected.is_some();
            let device_cursor_color = device(self.cursor_color);
            let device_selection_bg = selection_bg.map(device);
            let device_selection_fg = selection_fg.map(device);
            self.images
                .paint(ImageLayer::BelowText, image_origin, metrics, window);

            // Pass 2: glyphs, underlines, overlines, and block-drawing graphics.
            window.with_glyph_rasterization(antialias, false, |window| {
                window.paint_layer(viewport, |window| {
                    for entry in self.paint_rows(viewport, metrics, overlay, false) {
                        let row = entry.row;
                        let columns = entry.columns;
                        if columns == 0 {
                            continue;
                        }
                        let mut shapes = None;
                        let row_number = entry.row_number;
                        let row_has_marks = entry.row_has_marks;
                        let cursor_on_row = entry.cursor_on_row;
                        let y = entry.y;
                        let resolve_base = |raw: CellStyle| {
                            let mut style = raw;
                            if bright && let Some(color) = style.bright_fg {
                                style.foreground = color;
                            }
                            style.bold &= bold;
                            style.italic &= italic;
                            if prefer_palette && style.extended_fg {
                                style.foreground = colors::nearest(style.foreground, &self.palette);
                            }
                            if contrast {
                                style.foreground =
                                    colors::contrasting(style.foreground, style.background);
                            }
                            style.foreground = device(style.foreground);
                            style.background = device(style.background);
                            style.underline_color = style.underline_color.map(device);
                            style
                        };
                        let mut last_raw_style: Option<(CellStyle, CellStyle)> = None;
                        let mut style_at = |col: usize| {
                            let raw = row.cells[col].style;
                            if !row_has_marks {
                                if let Some((prev_raw, resolved)) = last_raw_style
                                    && prev_raw == raw
                                {
                                    return resolved;
                                }
                                let resolved = resolve_base(raw);
                                last_raw_style = Some((raw, resolved));
                                return resolved;
                            }
                            let p = GridPoint {
                                col: col as u16,
                                row: row_number,
                            };
                            let mut style = resolve_base(raw);
                            if entry.selected_at(p, selection) {
                                style.selected = true;
                                style.background = device_selection_bg.unwrap_or(style.background);
                                style.foreground = device_selection_fg.unwrap_or(style.foreground);
                            } else if has_find && let Some(found) = self.find.color_at(p) {
                                style.background = device(found);
                                style.foreground = device(0x191919);
                            }
                            if cursor_on_row && self.cursor == Some(p) {
                                let mut fg = if using_local_theme {
                                    device(overlay.theme.cursor_text())
                                } else {
                                    style.background
                                };
                                let bg = device_cursor_color;
                                if fg == bg {
                                    // Keep the glyph legible when the cell and the configured cursor share a color.
                                    fg = if Hsla::from(rgb(bg)).l > 0.5 {
                                        0
                                    } else {
                                        0xffffff
                                    };
                                }
                                style.foreground = fg;
                                style.background = bg;
                            }
                            style
                        };
                        let row_y = bounds.origin.y + metrics.height * y as f32;
                        let mut col = 0;
                        let mut next_style = None;
                        while col < columns {
                            let cell = &row.cells[col];
                            if cell.wide == CellWide::SpacerTail {
                                col += 1;
                                continue;
                            }
                            let mut span = if cell.wide == CellWide::Wide { 2 } else { 1 };
                            let style = next_style.take().unwrap_or_else(|| style_at(col));
                            let ascii = row.single_ascii(col);
                            if ascii && (metrics.monospaced || ligatures) {
                                while col + span < columns && row.single_ascii(col + span) {
                                    let next = style_at(col + span);
                                    if next != style {
                                        next_style = Some(next);
                                        break;
                                    }
                                    span += 1;
                                }
                            }
                            let end = (col + span).min(row.cells.len());
                            if !style.hidden {
                                let rect = Bounds::new(
                                    point(
                                        bounds.origin.x + metrics.width * f32::from(col as u16),
                                        row_y,
                                    ),
                                    size(metrics.width * span, metrics.height),
                                );
                                let text = row.text_at(col..end);
                                style.paint_underline(rect, metrics, window);
                                if style.overline {
                                    window.paint_quad(fill(
                                        Bounds::new(rect.origin, size(rect.size.width, px(1.))),
                                        rgb(style.foreground),
                                    ));
                                }
                                let all_spaces = text.bytes().all(|byte| byte == b' ');
                                if all_spaces && style.underline == Underline::None && !style.strike
                                {
                                    col = end;
                                    continue;
                                }
                                if ascii
                                    && metrics.monospaced
                                    && !ligatures
                                    && style.underline == Underline::None
                                    && !style.strike
                                    && !(synthesize && (style.bold || style.italic))
                                {
                                    let index =
                                        usize::from(style.bold) + usize::from(style.italic) * 2;
                                    let (face, glyphs, baseline) =
                                        faces[index].get_or_insert_with(|| {
                                            let system = window.text_system();
                                            let font = overlay.config.face(
                                                overlay.font,
                                                style.bold,
                                                style.italic,
                                            );
                                            let face = system.resolve_font(&font);
                                            let size = px(metrics.font_size);
                                            let baseline =
                                                system.baseline_offset(face, size, metrics.height);
                                            (face, system.ascii_glyphs(face), baseline)
                                        });
                                    if text.bytes().all(|byte| {
                                        (32..=127).contains(&byte)
                                            && glyphs[usize::from(byte - 32)].is_some()
                                    }) {
                                        let _ = window.paint_ascii_run(
                                            rect.origin,
                                            rect,
                                            metrics.width,
                                            *baseline,
                                            *face,
                                            glyphs,
                                            px(metrics.font_size),
                                            Hsla::from(rgb(style.foreground)),
                                            text.as_bytes(),
                                        );
                                        col = end;
                                        continue;
                                    }
                                }
                                let graphic = if !ascii
                                    && span == 1
                                    && style.underline == Underline::None
                                    && !style.strike
                                {
                                    graphics::solid_glyph(text, rect, metrics.font_size, scale)
                                } else {
                                    None
                                };
                                if let Some(shape) = graphic {
                                    window.paint_quad(fill(shape, rgb(style.foreground)));
                                } else if !text.is_empty() {
                                    let shapes = shapes.get_or_insert_with(|| {
                                        let mut shapes =
                                            row.shapes.lock().unwrap_or_else(|e| e.into_inner());
                                        if shapes.font.as_ref() != Some(overlay.font)
                                            || shapes.metrics != Some(metrics)
                                            || shapes.synthesize != synthesize
                                            || shapes.face_overrides
                                                != overlay.config.face_overrides
                                            || shapes.font_revision != font_revision
                                        {
                                            shapes.font = Some(overlay.font.clone());
                                            shapes.metrics = Some(metrics);
                                            shapes.synthesize = synthesize;
                                            shapes.font_revision = font_revision;
                                            shapes.face_overrides = overlay.config.face_overrides;
                                            shapes.runs.clear();
                                        }
                                        shapes
                                    });
                                    let shaping = ShapingStyle::from(style);
                                    let key = (col, end, shaping);
                                    if shapes.runs.len() >= 512 && !shapes.runs.contains_key(&key) {
                                        shapes.runs.clear();
                                    }
                                    let (line, faux_italic, faux_bold) =
                                        shapes.runs.entry(key).or_insert_with(|| {
                                            let mut run = shaping.run(
                                                text.len(),
                                                overlay.font,
                                                overlay.config,
                                            );
                                            if !ascii
                                                && let Some(fallbacks) = &overlay.font.fallbacks
                                            {
                                                let system = window.text_system();
                                                let covered = |font: &Font| {
                                                    let face = system.resolve_font(font);
                                                    text.chars()
                                                        .filter(|c| {
                                                            *c != '\u{fe0f}' && *c != '\u{200d}'
                                                        })
                                                        .all(|c| {
                                                            system
                                                                .advance(
                                                                    face,
                                                                    px(metrics.font_size),
                                                                    c,
                                                                )
                                                                .is_ok()
                                                        })
                                                };
                                                if !covered(&run.font) {
                                                    for family in fallbacks.0.iter() {
                                                        if family == settings::SYMBOLS
                                                            && text.contains('\u{fe0f}')
                                                        {
                                                            continue;
                                                        }
                                                        let mut candidate = run.font.clone();
                                                        candidate.family = family.clone().into();
                                                        if covered(&candidate) {
                                                            run.font = candidate;
                                                            break;
                                                        }
                                                    }
                                                }
                                            }
                                            let system = window.text_system();
                                            let face = (synthesize
                                                && (shaping.italic || shaping.bold))
                                                .then(|| system.resolve_font(&run.font));
                                            let faux_italic = shaping.italic
                                                && face.is_some_and(|face| {
                                                    let mut normal = run.font.clone();
                                                    normal.style = gpui::FontStyle::Normal;
                                                    system.resolve_font(&normal) == face
                                                });
                                            let faux_bold = shaping.bold
                                                && face.is_some_and(|face| {
                                                    let mut normal = run.font.clone();
                                                    normal.weight = gpui::FontWeight::NORMAL;
                                                    system.resolve_font(&normal) == face
                                                });
                                            let line = system.shape_line(
                                                text.to_owned().into(),
                                                px(metrics.font_size),
                                                &[run],
                                                ascii.then_some(metrics.width),
                                            );
                                            (line, faux_italic, faux_bold)
                                        });
                                    window.with_content_mask(
                                        Some(ContentMask { bounds: rect }),
                                        |window| {
                                            let mut paint_shaped = |window: &mut Window| {
                                                let _ = line.paint(
                                                    rect.origin,
                                                    metrics.height,
                                                    window,
                                                    cx,
                                                );
                                                if *faux_bold {
                                                    let origin = point(
                                                        rect.origin.x + px(0.8),
                                                        rect.origin.y,
                                                    );
                                                    let _ = line.paint(
                                                        origin,
                                                        metrics.height,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            };
                                            if *faux_italic {
                                                window.with_glyph_rasterization(
                                                    antialias,
                                                    true,
                                                    paint_shaped,
                                                );
                                            } else {
                                                paint_shaped(window);
                                            }
                                        },
                                    );
                                }
                            }
                            col = end;
                        }
                    }
                });
            });
            self.images
                .paint(ImageLayer::AboveText, image_origin, metrics, window);
            if let Some(pos) = self.cursor
                && let Some(cell) = self.cell_at(pos)
            {
                let mut rect = metrics.cell_bounds(bounds, pos);
                if cell.wide == CellWide::Wide {
                    rect.size.width = metrics.width * 2.;
                }
                let tint = rgb(device(self.cursor_color));
                if let Some((from, progress)) = overlay.trail.filter(|_| self.cursor_visible) {
                    draw_cursor_trail(
                        window,
                        metrics.cell_bounds(bounds, from),
                        rect,
                        progress,
                        device(self.cursor_color),
                        shader,
                    );
                }
                if cursor_visible {
                    let mut caret = rect;
                    if let Some((from, progress)) = overlay.moving_cursor {
                        let origin = metrics.cell_bounds(bounds, from).origin;
                        let amount = 1. - (1. - progress).powi(3);
                        caret.origin = origin + (rect.origin - origin) * amount;
                    }
                    let thickness = px(overlay.config.cursor_thickness);
                    match cursor_style {
                        CursorVisualStyle::Bar | CursorVisualStyle::Underline => {
                            if cursor_style == CursorVisualStyle::Bar {
                                caret.size.width = thickness.min(caret.size.width);
                            } else {
                                let height = thickness.min(caret.size.height);
                                caret.origin.y = caret.bottom() - height;
                                caret.size.height = height;
                            }
                            let mut quad = fill(caret, tint);
                            if overlay.config.cursor_rounded {
                                quad.corner_radii = (thickness / 2.).into();
                            }
                            window.paint_quad(quad);
                        }
                        CursorVisualStyle::Block if overlay.moving_cursor.is_some() => {
                            let mut quad =
                                fill(caret, gpui::rgba((device(self.cursor_color) << 8) | 0xb0));
                            if overlay.config.cursor_rounded {
                                quad.corner_radii = px(2.).into();
                            }
                            window.paint_quad(quad);
                        }
                        CursorVisualStyle::BlockHollow => {
                            let mut quad = outline(caret, tint, BorderStyle::Solid);
                            if overlay.config.cursor_rounded {
                                quad.corner_radii = px(2.).into();
                            }
                            window.paint_quad(quad);
                        }
                        _ => {}
                    }
                }
                if !preedit.is_empty() {
                    let text = preedit.replace(['\n', '\r'], " ");
                    let mut style = cell.style;
                    style.underline = Underline::Single;
                    style.hidden = false;
                    let line = window.text_system().shape_line(
                        text.clone().into(),
                        px(metrics.font_size),
                        &[ShapingStyle::from(style).run(text.len(), overlay.font, overlay.config)],
                        None,
                    );
                    window.paint_quad(fill(
                        Bounds::new(
                            rect.origin,
                            size(line.width.max(metrics.width), metrics.height),
                        ),
                        rgb(style.background),
                    ));
                    let _ = line.paint(rect.origin, metrics.height, window, cx);
                }
            }
        });
    }
}

fn draw_cursor_trail(
    window: &mut Window,
    from: Bounds<Pixels>,
    to: Bounds<Pixels>,
    elapsed: f32,
    cursor: u32,
    effect: &str,
) {
    let life = 1. - elapsed;
    let tail = elapsed * elapsed * (3. - 2. * elapsed);
    let samples = if effect == "blazeNoTrail" { 1 } else { 24 };
    for index in 0..samples {
        let u = (index + 1) as f32 / samples as f32;
        let position = tail + (1. - tail) * u;
        let (tint, width, height, alpha) = match effect {
            "sweep" => (cursor, 1., (u * 1.4).min(1.), 0.4),
            "comet" => (colors::blend(0x729dff, cursor, u), u, u, 0.7),
            "blaze" => (colors::blend(0xf94109, 0xffdd63, u), 1.3, 1.2, 0.6),
            "blazeTapered" => (colors::blend(0xf94109, 0xffdd63, u), u, u, 0.8),
            "blazeNoTrail" => (0xff9c38, 1. + life, 1. + life * 0.5, 0.5),
            "rainbow" => {
                let color = gpui::hsla((u + elapsed).fract(), 0.85, 0.62, 1.).to_rgb();
                (
                    ((color.r * 255.) as u32) << 16
                        | ((color.g * 255.) as u32) << 8
                        | (color.b * 255.) as u32,
                    u,
                    u,
                    0.8,
                )
            }
            "gradient" => (colors::blend(0x7655dd, cursor, u), 1., u, 0.7),
            "frozen" => (colors::blend(0x218bbc, 0xc7ffff, u), u, 0.8, 0.75),
            _ => (cursor, 1., 1., 0.55),
        };
        let center = point(
            from.center().x + (to.center().x - from.center().x) * position,
            from.center().y + (to.center().y - from.center().y) * position,
        );
        let size = size(to.size.width * width, to.size.height * height);
        let rect = Bounds::new(
            point(center.x - size.width / 2., center.y - size.height / 2.),
            size,
        );
        window.paint_quad(
            fill(
                rect,
                gpui::rgba((tint << 8) | (255. * life * u * alpha) as u32),
            )
            .corner_radii(px(2.)),
        );
    }
}

impl CellStyle {
    // GPUI shapes single and wavy underlines. The remaining SGR variants
    // are cell decorations and must also cover empty cells in a styled run.
    fn paint_underline(self, rect: Bounds<Pixels>, metrics: CellMetrics, window: &mut Window) {
        let color = rgb(self.underline_color.unwrap_or(self.foreground));
        let y = rect.bottom() - px(2.);
        let mut stroke = |x, y, width| {
            window.paint_quad(fill(Bounds::new(point(x, y), size(width, px(1.))), color));
        };
        match self.underline {
            Underline::Double => {
                stroke(rect.origin.x, y - px(2.), rect.size.width);
                stroke(rect.origin.x, y, rect.size.width);
            }
            Underline::Dotted | Underline::Dashed => {
                let (width, step) = if self.underline == Underline::Dotted {
                    (px(1.), px(3.))
                } else {
                    (metrics.width * 0.6, metrics.width)
                };
                let mut x = rect.origin.x;
                while x < rect.right() {
                    stroke(x, y, width.min(rect.right() - x));
                    x += step;
                }
            }
            _ => {}
        }
    }
}

impl RenderConfig {
    fn face(&self, base: &Font, bold: bool, italic: bool) -> Font {
        let mut face = base.clone();
        let index = usize::from(bold) + 2 * usize::from(italic);
        if let Some((weight, style)) = index.checked_sub(1).and_then(|i| self.face_overrides[i]) {
            face.weight = weight;
            face.style = style;
        } else {
            if bold {
                face.weight = gpui::FontWeight((base.weight.0 + 300.).min(900.));
            }
            if italic {
                face = face.italic();
            }
        }
        face
    }
}

impl ShapingStyle {
    fn run(self, len: usize, font: &Font, config: &RenderConfig) -> TextRun {
        let face = config.face(font, self.bold, self.italic);
        let foreground = Hsla::from(rgb(self.foreground));
        TextRun {
            len,
            font: face,
            color: foreground,
            background_color: None,
            underline: matches!(self.underline, Underline::Single | Underline::Curly).then_some(
                UnderlineStyle {
                    thickness: px(1.),
                    color: self.underline_color.map(|c| rgb(c).into()),
                    wavy: self.underline == Underline::Curly,
                },
            ),
            strikethrough: self.strike.then_some(StrikethroughStyle {
                thickness: px(1.),
                color: Some(foreground),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ghostty_vt::terminal::{Options, ScrollViewport};

    #[test]
    #[ignore = "release-mode capture benchmark"]
    fn grid_capture_timings() -> Result<()> {
        use std::{hint::black_box, time::Instant};
        let ascii = "abcdefghijk xyz".repeat(10);
        let styled = format!(
            "\x1b[38;2;90;190;180m{:10}\x1b[7;34m{:10}\x1b[0m",
            "g", "hello"
        )
        .repeat(8);
        let unicode = "界e\u{301} 👩‍💻!".repeat(22);
        for (name, content, rows) in [
            ("ASCII", &ascii, 1..=52),
            ("SGR", &styled, 1..=52),
            ("Unicode", &unicode, 1..=52),
            ("one ASCII row", &ascii, 26..=26),
        ] {
            let mut term = Terminal::new(Options {
                cols: 160,
                rows: 52,
                ..Default::default()
            })?;
            let mut renderer = GridRenderer::new()?;
            let writes = [0, 1].map(|n| {
                rows.clone()
                    .map(|y| format!("\x1b[{y};1H{content}{n}"))
                    .collect::<String>()
            });
            let mut samples = Vec::with_capacity(650);
            for i in 0..674 {
                term.vt_write(writes[i % 2].as_bytes());
                let start = Instant::now();
                black_box(renderer.capture(&term)?);
                if i >= 24 {
                    samples.push(start.elapsed());
                }
            }
            samples.sort_unstable();
            eprintln!(
                "{name}, 160x52, n={}, median {:?}, p95 {:?}",
                samples.len(),
                samples[samples.len() / 2],
                samples[samples.len() * 95 / 100]
            );
        }
        // Scrolling one line on a full styled screen should reuse the shifted rows.
        let mut term = Terminal::new(Options {
            cols: 160,
            rows: 52,
            ..Default::default()
        })?;
        let mut renderer = GridRenderer::new()?;
        for y in 0..52 {
            term.vt_write(format!("{styled}{y:02}\r\n").as_bytes());
        }
        renderer.capture(&term)?;
        let mut samples = Vec::with_capacity(650);
        for i in 0..674 {
            term.vt_write(format!("{styled}{i:04}\r\n").as_bytes());
            let start = Instant::now();
            black_box(renderer.capture(&term)?);
            if i >= 24 {
                samples.push(start.elapsed());
            }
        }
        samples.sort_unstable();
        eprintln!(
            "scroll 1 SGR row, 160x52, n={}, median {:?}, p95 {:?}",
            samples.len(),
            samples[samples.len() / 2],
            samples[samples.len() * 95 / 100]
        );
        Ok(())
    }

    #[test]
    fn scroll_reuses_unchanged_rows_and_rebuilds_on_color_or_selection_changes() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 20,
            rows: 4,
            ..Default::default()
        })?;
        let mut renderer = GridRenderer::new()?;
        term.vt_write(b"line0\r\nline1\r\nline2\r\nline3");
        let first = renderer.capture(&term)?;
        term.vt_write(b"\r\nline4");
        let scrolled = renderer.capture(&term)?;
        assert_eq!(scrolled.lines[0].text.trim_end(), "line1");
        assert_eq!(scrolled.lines[1].text.trim_end(), "line2");
        assert_eq!(scrolled.lines[2].text.trim_end(), "line3");
        assert_eq!(scrolled.lines[3].text.trim_end(), "line4");
        assert!(Arc::ptr_eq(&first.lines[1], &scrolled.lines[0]));
        assert!(Arc::ptr_eq(&first.lines[2], &scrolled.lines[1]));
        // Modifying a row and scrolling in the same batch must rebuild the edited row.
        term.vt_write(b"\x1b[2;1HEDIT\x1b[4;1H\r\nline5");
        let edited_and_scrolled = renderer.capture(&term)?;
        assert_eq!(edited_and_scrolled.lines[0].text.trim_end(), "EDIT2");
        assert!(!Arc::ptr_eq(
            &scrolled.lines[1],
            &edited_and_scrolled.lines[0]
        ));
        assert!(Arc::ptr_eq(
            &scrolled.lines[2],
            &edited_and_scrolled.lines[1]
        ));
        // Viewport scrollback should also reuse unchanged rows.
        term.scroll_viewport(ScrollViewport::Top);
        let top = renderer.capture(&term)?;
        assert_eq!(top.lines[0].text.trim_end(), "line0");
        assert!(Arc::ptr_eq(&edited_and_scrolled.lines[0], &top.lines[2]));
        assert!(Arc::ptr_eq(&edited_and_scrolled.lines[1], &top.lines[3]));
        // Alternate screen switch must not reuse primary screen rows even when RowIds overlap.
        term.scroll_viewport(ScrollViewport::Bottom);
        let bottom = renderer.capture(&term)?;
        term.vt_write(b"\x1b[?1049h\x1b[HALT0");
        let alt = renderer.capture(&term)?;
        assert_eq!(alt.lines[0].text.trim_end(), "ALT0");
        term.vt_write(b"\x1b[?1049l");
        let back = renderer.capture(&term)?;
        assert_eq!(
            back.lines[0].text.trim_end(),
            bottom.lines[0].text.trim_end()
        );
        assert!(!Arc::ptr_eq(&alt.lines[0], &back.lines[0]));
        // Changing selection or palette colors must not reuse stale rows.
        term.vt_write(b"\x1b[2;1H\x1b[31mRED\x1b[0m");
        let red = renderer.capture(&term)?;
        let before_red = red.lines[1].cells[0].style.foreground;
        let mut palette = term.default_color_palette()?;
        palette.set(
            ghostty_vt::style::PaletteIndex(1),
            RgbColor {
                r: 0x11,
                g: 0x22,
                b: 0x33,
            },
        );
        term.set_default_color_palette(Some(palette))?;
        let recolored = renderer.capture(&term)?;
        assert!(!Arc::ptr_eq(&red.lines[1], &recolored.lines[1]));
        assert_ne!(before_red, 0x112233);
        assert_eq!(recolored.lines[1].cells[0].style.foreground, 0x112233);
        crate::terminal::copy_mode::select_all(&term)?;
        let selected = renderer.capture(&term)?;
        assert!(!Arc::ptr_eq(&recolored.lines[1], &selected.lines[1]));
        assert!(selected.lines[1].selection.is_some());
        Ok(())
    }

    fn edge_frame(bytes: &[u8]) -> Result<GridFrame> {
        let mut term = Terminal::new(Options {
            cols: 5,
            rows: 3,
            ..Default::default()
        })?;
        term.vt_write(bytes);
        GridRenderer::new()?.capture(&term)
    }

    fn rect(left: f32, top: f32, right: f32, bottom: f32) -> Bounds<Pixels> {
        Bounds::from_corners(point(px(left), px(top)), point(px(right), px(bottom)))
    }

    const EDGE_METRICS: CellMetrics = CellMetrics {
        width: px(8.),
        height: px(16.),
        font_size: DEFAULT_FONT_SIZE,
        monospaced: true,
    };

    // Five 8px columns and three 16px rows, with 5px and 2px of slack.
    fn backgrounds(
        frame: &GridFrame,
        mode: &str,
        alpha: u8,
        configure: impl FnOnce(&mut Overlay<'_>),
    ) -> Vec<gpui::PaintQuad> {
        let metrics = EDGE_METRICS;
        let mut config = RenderConfig::read(&Preferences::default());
        config.padding_color = mode.to_owned();
        config.display_p3 = false;
        config.rounded = true;
        config.cursor_rounded = true;
        let mut overlay = Overlay {
            font: &font("monospace"),
            cursor_on: false,
            forced_cursor: Some(CursorVisualStyle::Block),
            selection: None,
            preedit: "",
            theme: &crate::config::theme::all()[0],
            config: &config,
            copy_flash: None,
            trail: None,
            moving_cursor: None,
            vertical_offset: -metrics.height * frame.scroll_fraction,
            surface: PaneSurface {
                padding_x: px(10.),
                top: px(6.),
                bottom: px(6.),
                ..Default::default()
            },
        };
        configure(&mut overlay);
        let area = frame.background_area(
            rect(0., 0., 65., 62.),
            overlay.surface,
            metrics,
            overlay.vertical_offset,
            overlay.config,
        );
        let mut quads = vec![];
        frame.background_quads(&area, metrics, overlay, alpha, |q| quads.push(q));
        quads
    }

    #[test]
    fn connecting_pane_paints_the_whole_body_once_even_on_glass() {
        let body = rect(10., 20., 75., 82.);
        let surface = PaneSurface {
            padding_x: px(10.),
            bottom: px(6.),
            bottom_radius: px(9.),
            ..Default::default()
        };
        let area = surface.empty_area(body);
        for alpha in [128, 255] {
            let mut quads = vec![];
            area.base_quads(0x123456, alpha, |quad| quads.push(quad));
            assert_eq!(quads.len(), 1);
            let quad = &mut quads[0];
            assert_eq!(area.corner_mask(quad).unwrap().bounds, body);
            assert_eq!(quad.bounds, body);
            assert_eq!(quad.corner_radii.top_left, px(0.));
            assert_eq!(quad.corner_radii.bottom_right, px(9.));
            assert_eq!(
                quad.background,
                gpui::Background::from(gpui::rgba(0x12345600 | u32::from(alpha)))
            );
        }
    }

    #[test]
    fn rounded_marks_keep_their_shape_and_underlay_near_pane_corners() -> Result<()> {
        let mut frame = edge_frame(b"\x1b[41m\x1b[2J")?;
        let surface = PaneSurface {
            padding_x: px(4.),
            top: px(6.),
            bottom: px(6.),
            top_radius: px(9.),
            bottom_radius: px(9.),
            ..Default::default()
        };
        let area = surface.empty_area(rect(0., 0., 65., 62.));
        for (row, top, cursor, radius) in [(0, 6., true, 2.), (2, 38., false, 3.)] {
            let pos = GridPoint { row, col: 0 };
            frame.cursor = Some(pos);
            frame.cursor_visible = true;
            for alpha in [128, 255] {
                let quads = backgrounds(&frame, "always", alpha, |o| {
                    o.surface = surface;
                    o.cursor_on = cursor;
                    o.selection = (!cursor).then_some((pos, pos));
                });
                let cell = rect(4., top, 12., top + 16.);
                let mut layers = quads
                    .into_iter()
                    .filter(|q| q.bounds.contains(&cell.center()));
                let mut underlay = layers.next().unwrap();
                let mut mark = layers.next().unwrap();
                assert!(layers.next().is_none());
                assert_eq!(
                    underlay.background,
                    gpui::Background::from(gpui::rgba((frame.palette[1] << 8) | u32::from(alpha)))
                );
                assert!(area.corner_mask(&mut underlay).is_some());
                assert!(area.corner_mask(&mut mark).is_none());
                assert_eq!(mark.bounds, cell);
                assert_eq!(mark.corner_radii, gpui::Corners::all(px(radius)));
            }
        }
        Ok(())
    }

    #[test]
    fn mixed_rows_expand_only_edge_runs_and_keep_plain_row_fast_path() -> Result<()> {
        let frame = edge_frame(b"\x1b[2;1H\x1b[41m\x1b[2K\x1b[3;1H\x1b[42mA\x1b[0m   \x1b[44mB")?;
        let quads = backgrounds(&frame, "always", 255, |_| {});
        assert_eq!(quads.len(), 3);
        assert_eq!(quads[0].bounds, rect(0., 22., 65., 38.));
        assert_eq!(quads[1].bounds, rect(0., 38., 18., 62.));
        assert_eq!(quads[2].bounds, rect(42., 38., 65., 62.));
        for (q, index) in quads.iter().zip([1, 2, 4]) {
            assert_eq!(
                q.background,
                gpui::Background::from(rgb(frame.palette[index]))
            );
        }
        let glass = backgrounds(&frame, "always", 128, |_| {});
        assert_eq!(glass.len(), 5);
        assert_eq!(glass[0].bounds, rect(0., 0., 65., 22.));
        assert_eq!(
            glass[0].background,
            gpui::Background::from(gpui::rgba((frame.background << 8) | 128))
        );
        Ok(())
    }

    #[test]
    fn shrink_extends_the_visible_edge_instead_of_the_old_frame_width() -> Result<()> {
        let frame = edge_frame(b"\x1b[2;3H\x1b[41mA\x1b[42mB\x1b[3;1H\x1b[44mC")?;
        // The viewport now ends seven pixels into column three of five.
        for alpha in [128, 255] {
            let quads = backgrounds(&frame, "always", alpha, |o| o.surface.padding_x = px(21.));
            let edge = quads
                .iter()
                .find(|q| q.bounds.left() == px(37.) && q.bounds.top() == px(22.))
                .unwrap();
            assert_eq!(edge.bounds, rect(37., 22., 65., 38.));
            assert_eq!(
                edge.background,
                gpui::Background::from(gpui::rgba((frame.palette[1] << 8) | u32::from(alpha)))
            );
            // A shorter opaque run followed by default cells must stop at its real end.
            assert!(quads.iter().any(|q| q.bounds == rect(0., 38., 29., 62.)));
            if alpha < 255 {
                assert_eq!(quads[0].bounds, rect(0., 0., 65., 22.));
            }
        }
        Ok(())
    }

    #[test]
    fn shrink_while_scrolling_keeps_the_last_visible_row_before_overscan() -> Result<()> {
        let mut frame = edge_frame(b"\x1b[3;1H\x1b[41m\x1b[2K")?;
        let edge = edge_frame(b"\x1b[42m\x1b[2J")?.lines[0].clone();
        frame.add_scroll_edge(Some(edge), 0.5);
        let quads = backgrounds(&frame, "always", 128, |o| {
            o.surface.top = px(15.);
            o.surface.bottom = px(15.);
        });
        assert_eq!(quads.len(), 3);
        assert_eq!(quads[2].bounds, rect(0., 39., 65., 62.));
        assert_eq!(
            quads[2].background,
            gpui::Background::from(gpui::rgba((frame.palette[1] << 8) | 128))
        );
        Ok(())
    }

    #[test]
    fn short_frame_fills_through_the_bottom_padding() -> Result<()> {
        let mut frame = edge_frame(b"\x1b[2;1H\x1b[41m\x1b[2K")?;
        frame.lines = frame.lines[..2].into();
        let quads = backgrounds(&frame, "always", 128, |_| {});
        assert_eq!(quads[1].bounds, rect(0., 22., 65., 62.));
        Ok(())
    }

    #[test]
    fn disabled_program_colors_use_the_grid_color_space_for_theme_padding() -> Result<()> {
        let mut frame = edge_frame(b"")?;
        frame.background = 0x506b92;
        let mut config = RenderConfig::read(&Preferences::default());
        config.padding_color = "off".into();
        for display_p3 in [true, false] {
            config.display_p3 = display_p3;
            let grid = display_color(frame.background, display_p3);
            for theme_background in [frame.background, 0xa04938] {
                let surface = PaneSurface {
                    padding_x: px(10.),
                    theme_background,
                    ..Default::default()
                };
                let area = frame.background_area(
                    rect(0., 0., 65., 48.),
                    surface,
                    EDGE_METRICS,
                    px(0.),
                    &config,
                );
                for alpha in [128, 255] {
                    let mut quads = vec![];
                    area.base_quads(grid, alpha, |quad| quads.push(quad));
                    // Compare fractional cell slack and padding on either side of the inset.
                    let padding = display_color(theme_background, display_p3);
                    for (x, color) in [(54., grid), (56., padding)] {
                        let p = point(px(x), px(20.));
                        let quad = quads.iter().find(|q| q.bounds.contains(&p)).unwrap();
                        assert_eq!(
                            quad.background,
                            gpui::Background::from(gpui::rgba((color << 8) | u32::from(alpha)))
                        );
                    }
                }
            }
        }
        Ok(())
    }

    #[test]
    fn padding_modes_respect_the_screen_and_docked_header() -> Result<()> {
        let mut frame = edge_frame(b"\x1b[41m\x1b[2J")?;
        for alt in [false, true] {
            frame.alternate_screen = alt;
            for (mode, extends) in [("off", false), ("automatic", alt), ("always", true)] {
                let quads = backgrounds(&frame, mode, 255, |o| o.surface.top = px(0.));
                let expected = if extends {
                    rect(0., 0., 65., 16.)
                } else {
                    rect(10., 0., 50., 16.)
                };
                assert_eq!(quads[0].bounds, expected, "{mode} alt={alt}");
                assert_eq!(
                    quads[2].bounds.bottom(),
                    px(if extends { 62. } else { 48. })
                );
            }
        }
        Ok(())
    }

    #[test]
    fn edge_marks_do_not_replace_the_program_color_in_the_padding() -> Result<()> {
        for col in [0, 4] {
            let pos = GridPoint { row: 1, col };
            let x = 10. + f32::from(col) * 8.;
            for mark in ["selection", "copy", "find", "cursor"] {
                let mut frame = edge_frame(b"\x1b[2;1H\x1b[41m\x1b[2K")?;
                frame.cursor = Some(pos);
                frame.cursor_visible = true;
                if mark == "find" {
                    frame.find.selected = Some((pos, pos));
                }
                let quads = backgrounds(&frame, "always", 255, |o| {
                    o.cursor_on = mark == "cursor";
                    if mark == "selection" || mark == "copy" {
                        o.selection = Some((pos, pos));
                        o.copy_flash = (mark == "copy").then_some(0.5);
                    }
                });
                let cell = rect(x, 22., x + 8., 38.);
                let margin = point(px(if col == 0 { 2. } else { 63. }), px(27.));
                let outside = quads
                    .iter()
                    .rev()
                    .find(|q| q.bounds.contains(&margin))
                    .unwrap();
                assert_eq!(
                    outside.background,
                    gpui::Background::from(rgb(frame.palette[1])),
                    "{col} {mark}"
                );
                let inside = quads
                    .iter()
                    .rev()
                    .find(|q| q.bounds.contains(&cell.center()))
                    .unwrap();
                assert_eq!(inside.bounds, cell, "{col} {mark}");
                assert_ne!(inside.background, outside.background, "{col} {mark}");
            }
        }
        Ok(())
    }

    #[test]
    fn smooth_scroll_extends_the_visible_overscan_row_at_either_edge() -> Result<()> {
        let mut frame = edge_frame(b"\x1b[41m\x1b[2J")?;
        let edge = edge_frame(b"\x1b[42m\x1b[2J")?.lines[0].clone();
        for (fraction, index, expected) in [
            (-0.25, 0, rect(0., 0., 65., 10.)),
            (0.5, 3, rect(0., 46., 65., 62.)),
        ] {
            frame.add_scroll_edge(Some(edge.clone()), fraction);
            let quads = backgrounds(&frame, "always", 128, |_| {});
            assert_eq!(quads.len(), 4);
            assert_eq!(quads[index].bounds, expected);
            assert_eq!(
                quads[index].background,
                gpui::Background::from(gpui::rgba((frame.palette[2] << 8) | 128))
            );
            assert!(
                quads
                    .windows(2)
                    .all(|pair| pair[0].bounds.bottom() == pair[1].bounds.top())
            );
        }
        frame.add_scroll_edge(None, 0.);
        let anchored = backgrounds(&frame, "always", 255, |o| o.vertical_offset = px(2.));
        assert_eq!(anchored[0].bounds, rect(0., 0., 65., 24.));
        assert_eq!(anchored[2].bounds, rect(0., 40., 65., 62.));
        Ok(())
    }

    #[test]
    fn paint_extent_keeps_wide_glyphs_and_erased_backgrounds() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 80,
            rows: 3,
            ..Default::default()
        })?;
        term.vt_write("x界\r\n\x1b[41m\x1b[K".as_bytes());
        let frame = GridRenderer::new()?.capture(&term)?;
        assert_eq!(frame.lines[0].painted_columns, 3);
        assert_eq!(frame.lines[1].painted_columns, 80);
        assert_eq!(frame.lines[2].painted_columns, 0);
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
        let frame = GridRenderer::new()?.capture(&term)?;
        let cells = &frame.lines[0].cells;
        assert_eq!(cells[0].style.background, 0x010203);
        assert_eq!(cells[1].style, cells[0].style);
        assert_eq!(cells[2].style.background, frame.palette[4]);
        assert_eq!(cells[3].style, cells[2].style);
        assert_eq!(cells[4].style.background, frame.background);
        assert_eq!(frame.lines[0].painted_columns, 4);
        assert_eq!(frame.lines[1].text_at(1..3), "e\u{301}z");
        assert_eq!(frame.lines[1].links, [(1..3, "https://example.org".into())]);
        Ok(())
    }

    #[test]
    fn hyperlink_runs_keep_distinct_targets_gaps_and_old_frames() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 18,
            rows: 2,
            ..Default::default()
        })?;
        let mut renderer = GridRenderer::new()?;
        let prefix = format!("https://example.org/{}", "x".repeat(520));
        let a = format!("{prefix}a");
        let b = format!("{prefix}b");
        let link = |uri: &str, label: &str| format!("\x1b]8;;{uri}\x1b\\{label}\x1b]8;;\x1b\\");
        term.vt_write(
            format!(
                "{}{}{} {}",
                link(&a, "ab"),
                link(&b, "cd"),
                link(&b, "ef"),
                link(&b, "gh")
            )
            .as_bytes(),
        );
        let frame = renderer.capture(&term)?;
        assert_eq!(
            frame.lines[0].links,
            [(0..2, a), (2..6, b.clone()), (7..9, b.clone())]
        );
        let saved = frame.for_saved_screen();
        assert!(Arc::ptr_eq(&frame.lines, &saved.lines));
        term.vt_write(b"\r\x1b[2K");
        let cleared = renderer.capture(&term)?;
        assert!(cleared.lines[0].links.is_empty());
        assert_eq!(saved.links_at(GridPoint { row: 0, col: 5 }), [b]);
        Ok(())
    }

    #[test]
    fn fractional_scroll_includes_visible_history_edge() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 9,
            rows: 2,
            ..Default::default()
        })?;
        term.vt_write(b"alpha\r\nbeta\r\ngamma");
        let mut render = GridRenderer::new()?;
        let mut live = render.capture(&term)?;
        term.scroll_viewport(ScrollViewport::Top);
        live.add_scroll_edge(render.capture_scroll_edge(&term, -1)?, -0.25);
        let mut history = render.capture(&term)?;
        term.scroll_viewport(ScrollViewport::Bottom);
        history.add_scroll_edge(render.capture_scroll_edge(&term, 1)?, 0.5);
        assert_eq!(live.overscan.unwrap().text.trim(), "alpha");
        assert_eq!(history.overscan.unwrap().text.trim(), "gamma");
        assert_eq!(history.scroll_fraction, 0.5);
        Ok(())
    }

    #[test]
    fn cursor_style_and_blink_follow_program_requests_and_default_reset() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 10,
            rows: 2,
            ..Default::default()
        })?;
        term.set_default_cursor_style(Some(ghostty_vt::terminal::CursorStyle::Bar))?
            .set_default_cursor_blink(Some(true))?;
        let mut renderer = GridRenderer::new()?;
        for (sequence, shape, blinks) in [
            ("\x1b[0 q", CursorVisualStyle::Bar, true),
            ("\x1b[2 q", CursorVisualStyle::Block, false),
            ("\x1b[3 q", CursorVisualStyle::Underline, true),
            ("\x1b[4 q", CursorVisualStyle::Underline, false),
            ("\x1b[5 q", CursorVisualStyle::Bar, true),
            ("\x1b[6 q", CursorVisualStyle::Bar, false),
            ("\x1b[0 q", CursorVisualStyle::Bar, true),
        ] {
            term.vt_write(sequence.as_bytes());
            let frame = renderer.capture(&term)?;
            assert_eq!(frame.cursor_style, shape);
            assert_eq!(frame.cursor_blinking, blinks);
        }
        term.vt_write(b"\x1b[?25l");
        assert!(!renderer.capture(&term)?.cursor_blinking);
        term.vt_write(b"\x1b[?25h");
        assert!(renderer.capture(&term)?.cursor_blinking);
        Ok(())
    }

    #[test]
    fn ghostty_tracks_select_all_when_the_live_screen_scrolls() -> Result<()> {
        let mut terminal = Terminal::new(Options {
            cols: 12,
            rows: 2,
            ..Default::default()
        })?;
        terminal.vt_write(b"past\r\ncurrent\r\n");
        let mut renderer = GridRenderer::new()?;
        renderer.capture(&terminal)?;
        crate::terminal::copy_mode::select_all(&terminal)?;
        let selected = renderer.capture(&terminal)?;
        assert!(selected.lines[0].selection.is_some());
        terminal.vt_write(b"later");
        assert!(
            !crate::terminal::copy_mode::copy_selected(&terminal)?
                .unwrap()
                .contains("later")
        );
        terminal.set_selection(None)?;
        let cleared = renderer.capture(&terminal)?;
        assert!(cleared.lines.iter().all(|r| r.selection.is_none()));
        Ok(())
    }

    #[test]
    fn fractional_cell_metrics_hit_the_cell_after_cjk_and_emoji() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 9,
            rows: 2,
            ..Default::default()
        })?;
        term.vt_write("a界😀z\x1b[3G".as_bytes());
        let frame = GridRenderer::new()?.capture(&term)?;
        assert_eq!(frame.cursor, Some(GridPoint { row: 0, col: 1 }));
        let metrics = CellMetrics {
            width: px(9.5),
            height: px(20.25),
            font_size: DEFAULT_FONT_SIZE,
            monospaced: true,
        };
        let bounds = Bounds::new(point(px(2.25), px(6.5)), size(px(85.5), px(40.5)));
        let point = metrics.point_at(bounds, point(px(50.0), px(9.0)), frame.cols, frame.rows);
        assert_eq!(point, GridPoint { row: 0, col: 5 });
        assert_eq!(frame.selected_text(point, point), "z");
        assert_eq!(metrics.cell_bounds(bounds, point).origin.x, px(49.75));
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
        let frame = GridRenderer::new()?.capture(&term)?;
        let row = &frame.lines[0];
        assert_eq!(row.text_at(0..5), "a   e\u{301}");
        assert!(row.cells[1..4].iter().all(|cell| cell.empty));
        Ok(())
    }

    #[test]
    fn captures_graphemes_styles_and_mouse_modes_across_updates() -> Result<()> {
        let mut term = Terminal::new(Options {
            cols: 5,
            rows: 3,
            ..Default::default()
        })?;
        term.vt_write("a界e\u{301}xY\r\nz".as_bytes());
        let mut renderer = GridRenderer::new()?;
        let frame = renderer.capture(&term)?;
        let p = |row, col| GridPoint { row, col };
        assert_eq!(frame.selected_text(p(0, 2), p(0, 2)), "界");
        assert_eq!(frame.selected_text(p(2, 4), p(0, 2)), "界e\u{301}xY\nz");
        term.vt_write(b"\x1b[?1003h\x1b[31;4mQ");
        let updated = renderer.capture(&term)?;
        assert!(updated.mouse_reporting && updated.mouse_motion && updated.mouse_drag);
        assert_eq!(updated.lines[2].cells[1].style.underline, Underline::Single);
        assert_ne!(
            updated.lines[2].cells[0].style.foreground,
            updated.lines[2].cells[1].style.foreground
        );
        assert_eq!(updated.selected_text(p(2, 0), p(2, 1)), "zQ");
        assert_eq!(frame.selected_text(p(2, 0), p(2, 1)), "z");
        term.vt_write(b"\r\nnext\r\nline");
        term.scroll_viewport(ScrollViewport::Top);
        let history = renderer.capture(&term)?;
        assert_eq!(history.selected_text(p(0, 0), p(0, 0)), "a");
        Ok(())
    }

    #[test]
    fn empty_grid_has_no_mouse_selection() -> Result<()> {
        let terminal = Terminal::new(Options::default())?;
        let mut frame = GridRenderer::new()?.capture(&terminal)?;
        frame.lines = Arc::from([]);
        let point = GridPoint { row: 0, col: 0 };
        assert!(frame.selectable_unit(point, 3).is_none());
        assert!(frame.selected_text(point, point).is_empty());
        Ok(())
    }
}
