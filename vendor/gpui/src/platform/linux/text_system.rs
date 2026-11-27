use crate::{
    Bounds, DevicePixels, Font, FontFeatures, FontId, FontMetrics, FontRun, FontStyle, FontWeight,
    GlyphId, LineLayout, Pixels, PlatformTextSystem, Point, RenderGlyphParams, SUBPIXEL_VARIANTS_X,
    SUBPIXEL_VARIANTS_Y, ShapedGlyph, ShapedRun, SharedString, Size, point, size,
};
use anyhow::{Context as _, Ok, Result};
use collections::HashMap;
use cosmic_text::{
    Attrs, AttrsList, CacheKey, Family, Font as CosmicTextFont, FontFeatures as CosmicFontFeatures,
    Fallback, FontSystem, PlatformFallback, ShapeBuffer, ShapeLine, SwashCache, fontdb,
};

use itertools::Itertools;
use parking_lot::RwLock;
use pathfinder_geometry::{
    rect::{RectF, RectI},
    vector::{Vector2F, Vector2I},
};
use smallvec::SmallVec;
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) struct CosmicTextSystem {
    state: RwLock<CosmicTextSystemState>,
    loaded_all: AtomicBool,
}

fn first_family(db: &mut fontdb::Database, directories: &[&str], files: &[&str], fallback: &str) {
    for dir in directories {
        let directory = Path::new(dir);
        if !directory.join(files[0]).is_file() {
            continue;
        }
        let before = db.len();
        for file in files {
            let _ = db.load_font_file(directory.join(file));
        }
        if db.len() > before {
            return;
        }
    }
    if let std::result::Result::Ok(fonts) = std::process::Command::new("fc-match")
        .args(["-f", "%{file}\n", fallback])
        .output()
        && fonts.status.success()
    {
        for file in String::from_utf8_lossy(&fonts.stdout).lines() {
            let _ = db.load_font_file(file);
        }
    }
}

const SYMBOLS: &str = "Symbols Nerd Font Mono";
const TERMINAL_SYMBOLS: &str = "Rexorz Terminal Symbols";
const MONOSPACE: &str = "IBM Plex Mono";

struct BundledFallback {
    common: Vec<&'static str>,
}

impl BundledFallback {
    fn font_system(locale: String, db: fontdb::Database) -> FontSystem {
        let common = PlatformFallback
            .common_fallback()
            .iter()
            .copied()
            .chain([TERMINAL_SYMBOLS, SYMBOLS, MONOSPACE])
            .collect();
        FontSystem::new_with_locale_and_db_and_fallback(locale, db, Self { common })
    }
}

impl Fallback for BundledFallback {
    fn common_fallback(&self) -> &[&'static str] {
        &self.common
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        PlatformFallback.forbidden_fallback()
    }

    fn script_fallback(&self, script: unicode_script::Script, locale: &str) -> &[&'static str] {
        PlatformFallback.script_fallback(script, locale)
    }
}

fn startup_font_database() -> (fontdb::Database, bool) {
    let mut db = fontdb::Database::new();
    first_family(
        &mut db,
        &["/usr/share/fonts/adwaita-sans-fonts"],
        &["AdwaitaSans-Regular.ttf", "AdwaitaSans-Italic.ttf"],
        "sans-serif",
    );
    let loaded_all = !db.faces().any(|face| !face.monospaced);
    if loaded_all {
        db.load_system_fonts();
    }
    macro_rules! font_bytes {
        ($name:literal) => {
            &include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/fonts/", $name))[..]
        };
    }
    for bytes in [
        font_bytes!("IBMPlexMono-Regular.ttf"),
        font_bytes!("IBMPlexMono-Bold.ttf"),
        font_bytes!("IBMPlexMono-Italic.ttf"),
        font_bytes!("IBMPlexMono-BoldItalic.ttf"),
        font_bytes!("SymbolsNerdFontMono-Regular.ttf"),
        font_bytes!("RexorzTerminalSymbols.ttf"),
    ] {
        db.load_font_source(fontdb::Source::Binary(Arc::new(bytes)));
    }
    if !loaded_all {
        db.set_monospace_family(MONOSPACE);
        db.set_sans_serif_family("Open Sans");
        db.set_serif_family("DejaVu Serif");
    }
    (db, loaded_all)
}

fn file_source(source: &fontdb::Source) -> Option<&PathBuf> {
    match source {
        fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => Some(path),
        fontdb::Source::Binary(_) => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct FontKey {
    family: SharedString,
    features: FontFeatures,
}

impl FontKey {
    fn new(family: SharedString, features: FontFeatures) -> Self {
        Self { family, features }
    }
}

struct CosmicTextSystemState {
    swash_cache: SwashCache,
    font_system: FontSystem,
    system_family: String,
    scratch: ShapeBuffer,
    /// Contains all already loaded fonts, including all faces. Indexed by `FontId`.
    loaded_fonts: Vec<LoadedFont>,
    /// Caches the `FontId`s associated with a specific family to avoid iterating the font database
    /// for every font face in a family.
    font_ids_by_family_cache: HashMap<FontKey, SmallVec<[FontId; 4]>>,
}

struct LoadedFont {
    font: Arc<CosmicTextFont>,
    features: CosmicFontFeatures,
    is_known_emoji_font: bool,
}

impl CosmicTextSystem {
    pub(crate) fn new() -> Self {
        let (db, loaded_all) = startup_font_database();
        let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
            .into_iter()
            .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
            .unwrap_or_else(|| "en-US".into());
        let locale = locale.split('.').next().unwrap_or("en-US").replace('_', "-");
        let font_system = BundledFallback::font_system(locale, db);
        let system_family = font_system
            .db()
            .faces()
            .find(|face| {
                face.families
                    .iter()
                    .any(|family| family.0 == "IBM Plex Sans")
            })
            .or_else(|| font_system.db().faces().find(|face| !face.monospaced))
            .and_then(|face| face.families.first())
            .map_or_else(|| "IBM Plex Sans".into(), |family| family.0.clone());
        Self {
            state: RwLock::new(CosmicTextSystemState {
                font_system,
                system_family,
                swash_cache: SwashCache::new(),
                scratch: ShapeBuffer::default(),
                loaded_fonts: Vec::new(),
                font_ids_by_family_cache: HashMap::default(),
            }),
            loaded_all: AtomicBool::new(loaded_all),
        }
    }
}

impl Default for CosmicTextSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl PlatformTextSystem for CosmicTextSystem {
    fn load_installed_fonts(&self) -> bool {
        if self.loaded_all.swap(true, Ordering::AcqRel) {
            return false;
        }
        let mut discovered = fontdb::Database::new();
        discovered.load_system_fonts();
        let mut state = self.state.write();
        let mut merged = state.font_system.db().clone();
        let startup: std::collections::HashSet<_> = merged
            .faces()
            .filter_map(|face| Some((file_source(&face.source)?.clone(), face.index)))
            .collect();
        let old_count = merged.len();
        for face in discovered.faces() {
            if !file_source(&face.source)
                .is_some_and(|path| startup.contains(&(path.clone(), face.index)))
            {
                merged.push_face_info(face.clone());
            }
        }
        use fontdb::Family as Generic;
        let aliases_changed = [
            Generic::Serif,
            Generic::SansSerif,
            Generic::Monospace,
            Generic::Cursive,
            Generic::Fantasy,
        ]
        .iter()
        .any(|family| merged.family_name(family) != discovered.family_name(family));
        if merged.len() == old_count && !aliases_changed {
            return false;
        }
        merged.set_serif_family(discovered.family_name(&Generic::Serif));
        merged.set_sans_serif_family(discovered.family_name(&Generic::SansSerif));
        merged.set_monospace_family(discovered.family_name(&Generic::Monospace));
        merged.set_cursive_family(discovered.family_name(&Generic::Cursive));
        merged.set_fantasy_family(discovered.family_name(&Generic::Fantasy));
        state.font_system = BundledFallback::font_system(state.font_system.locale().to_owned(), merged);
        state.font_ids_by_family_cache.clear();
        true
    }

    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        self.state.write().add_fonts(fonts)
    }

    fn all_font_names(&self) -> Vec<String> {
        let mut result = self
            .state
            .read()
            .font_system
            .db()
            .faces()
            .filter_map(|face| face.families.first().map(|family| family.0.clone()))
            .collect_vec();
        result.sort();
        result.dedup();
        result
    }

    fn font_id(&self, font: &Font) -> Result<FontId> {
        // todo(linux): Do we need to use CosmicText's Font APIs? Can we consolidate this to use font_kit?
        let mut state = self.state.write();
        let key = FontKey::new(font.family.clone(), font.features.clone());
        let candidates = if let Some(font_ids) = state.font_ids_by_family_cache.get(&key) {
            font_ids.as_slice()
        } else {
            let font_ids = state.load_family(&font.family, &font.features)?;
            state.font_ids_by_family_cache.insert(key.clone(), font_ids);
            state.font_ids_by_family_cache[&key].as_ref()
        };

        // todo(linux) ideally we would make fontdb's `find_best_match` pub instead of using font-kit here
        let candidate_properties = candidates
            .iter()
            .map(|font_id| {
                let database_id = state.loaded_font(*font_id).font.id();
                let face_info = state.font_system.db().face(database_id).expect("");
                face_info_into_properties(face_info)
            })
            .collect::<SmallVec<[_; 4]>>();

        let ix =
            font_kit::matching::find_best_match(&candidate_properties, &font_into_properties(font))
                .context("requested font family contains no font matching the other parameters")?;

        Ok(candidates[ix])
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        let metrics = self
            .state
            .read()
            .loaded_font(font_id)
            .font
            .as_swash()
            .metrics(&[]);

        FontMetrics {
            units_per_em: metrics.units_per_em as u32,
            ascent: metrics.ascent,
            descent: -metrics.descent, // todo(linux) confirm this is correct
            line_gap: metrics.leading,
            underline_position: metrics.underline_offset,
            underline_thickness: metrics.stroke_size,
            cap_height: metrics.cap_height,
            x_height: metrics.x_height,
            // todo(linux): Compute this correctly
            bounding_box: Bounds {
                origin: point(0.0, 0.0),
                size: size(metrics.max_width, metrics.ascent + metrics.descent),
            },
        }
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        let lock = self.state.read();
        let glyph_metrics = lock.loaded_font(font_id).font.as_swash().glyph_metrics(&[]);
        let glyph_id = glyph_id.0 as u16;
        // todo(linux): Compute this correctly
        // see https://github.com/servo/font-kit/blob/master/src/loaders/freetype.rs#L614-L620
        Ok(Bounds {
            origin: point(0.0, 0.0),
            size: size(
                glyph_metrics.advance_width(glyph_id),
                glyph_metrics.advance_height(glyph_id),
            ),
        })
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        self.state.read().advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        self.state.read().glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        self.state.write().raster_bounds(params)
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        self.state.write().rasterize_glyph(params, raster_bounds)
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        self.state.write().layout_line(text, font_size, runs)
    }
}

impl CosmicTextSystemState {
    fn loaded_font(&self, font_id: FontId) -> &LoadedFont {
        &self.loaded_fonts[font_id.0]
    }

    #[profiling::function]
    fn add_fonts(&mut self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        let db = self.font_system.db_mut();
        for bytes in fonts {
            match bytes {
                Cow::Borrowed(embedded_font) => {
                    db.load_font_source(fontdb::Source::Binary(Arc::new(embedded_font)));
                }
                Cow::Owned(bytes) => {
                    db.load_font_data(bytes);
                }
            }
        }
        self.font_ids_by_family_cache.clear();
        Ok(())
    }

    #[profiling::function]
    fn load_family(
        &mut self,
        name: &str,
        features: &FontFeatures,
    ) -> Result<SmallVec<[FontId; 4]>> {
        // TODO: Determine the proper system UI font.
        let name = crate::text_system::font_name_with_fallbacks(name, &self.system_family);

        let families = self
            .font_system
            .db()
            .faces()
            .filter(|face| face.families.iter().any(|family| *name == family.0))
            .map(|face| (face.id, face.post_script_name.clone()))
            .collect::<SmallVec<[_; 4]>>();

        let mut loaded_font_ids = SmallVec::new();
        for (font_id, postscript_name) in families {
            let font = self
                .font_system
                .get_font(font_id)
                .context("Could not load font")?;

            // A symbol or emoji family can be valid without a Latin 'm'.
            // Keep it available for explicit ordered terminal fallbacks.
            let font_id = FontId(self.loaded_fonts.len());
            loaded_font_ids.push(font_id);
            self.loaded_fonts.push(LoadedFont {
                font,
                features: features.try_into()?,
                is_known_emoji_font: check_is_known_emoji_font(&postscript_name),
            });
        }

        Ok(loaded_font_ids)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        let glyph_metrics = self.loaded_font(font_id).font.as_swash().glyph_metrics(&[]);
        Ok(Size {
            width: glyph_metrics.advance_width(glyph_id.0 as u16),
            height: glyph_metrics.advance_height(glyph_id.0 as u16),
        })
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        let glyph_id = self.loaded_font(font_id).font.as_swash().charmap().map(ch);
        if glyph_id == 0 {
            None
        } else {
            Some(GlyphId(glyph_id.into()))
        }
    }

    fn raster_bounds(&mut self, params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        let font = &self.loaded_fonts[params.font_id.0].font;
        let subpixel_shift = point(
            params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32 / params.scale_factor,
            params.subpixel_variant.y as f32 / SUBPIXEL_VARIANTS_Y as f32 / params.scale_factor,
        );
        let image = self
            .swash_cache
            .get_image(
                &mut self.font_system,
                CacheKey::new(
                    font.id(),
                    params.glyph_id.0 as u16,
                    (params.font_size * params.scale_factor).into(),
                    (subpixel_shift.x, subpixel_shift.y.trunc()),
                    if params.synthetic_italic { cosmic_text::CacheKeyFlags::FAKE_ITALIC } else { cosmic_text::CacheKeyFlags::empty() },
                )
                .0,
            )
            .clone()
            .with_context(|| format!("no image for {params:?} in font {font:?}"))?;
        Ok(Bounds {
            origin: point(image.placement.left.into(), (-image.placement.top).into()),
            size: size(image.placement.width.into(), image.placement.height.into()),
        })
    }

    #[profiling::function]
    fn rasterize_glyph(
        &mut self,
        params: &RenderGlyphParams,
        glyph_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        if glyph_bounds.size.width.0 == 0 || glyph_bounds.size.height.0 == 0 {
            anyhow::bail!("glyph bounds are empty");
        } else {
            let bitmap_size = glyph_bounds.size;
            let font = &self.loaded_fonts[params.font_id.0].font;
            let subpixel_shift = point(
                params.subpixel_variant.x as f32 / SUBPIXEL_VARIANTS_X as f32 / params.scale_factor,
                params.subpixel_variant.y as f32 / SUBPIXEL_VARIANTS_Y as f32 / params.scale_factor,
            );
            let mut image = self
                .swash_cache
                .get_image(
                    &mut self.font_system,
                    CacheKey::new(
                        font.id(),
                        params.glyph_id.0 as u16,
                        (params.font_size * params.scale_factor).into(),
                        (subpixel_shift.x, subpixel_shift.y.trunc()),
                        if params.synthetic_italic { cosmic_text::CacheKeyFlags::FAKE_ITALIC } else { cosmic_text::CacheKeyFlags::empty() },
                    )
                    .0,
                )
                .clone()
                .with_context(|| format!("no image for {params:?} in font {font:?}"))?;

            if params.is_emoji {
                // Convert from RGBA to BGRA.
                for pixel in image.data.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
            } else if !params.antialias {
                for coverage in &mut image.data {
                    *coverage = if *coverage >= 128 { 255 } else { 0 };
                }
            }

            Ok((bitmap_size, image.data))
        }
    }

    /// This is used when cosmic_text has chosen a fallback font instead of using the requested
    /// font, typically to handle some unicode characters. When this happens, `loaded_fonts` may not
    /// yet have an entry for this fallback font, and so one is added.
    ///
    /// Note that callers shouldn't use this `FontId` somewhere that will retrieve the corresponding
    /// `LoadedFont.features`, as it will have an arbitrarily chosen or empty value. The only
    /// current use of this field is for the *input* of `layout_line`, and so it's fine to use
    /// `font_id_for_cosmic_id` when computing the *output* of `layout_line`.
    fn font_id_for_cosmic_id(&mut self, id: cosmic_text::fontdb::ID) -> FontId {
        if let Some(ix) = self
            .loaded_fonts
            .iter()
            .position(|loaded_font| loaded_font.font.id() == id)
        {
            FontId(ix)
        } else {
            let font = self.font_system.get_font(id).unwrap();
            let face = self.font_system.db().face(id).unwrap();

            let font_id = FontId(self.loaded_fonts.len());
            self.loaded_fonts.push(LoadedFont {
                font,
                features: CosmicFontFeatures::new(),
                is_known_emoji_font: check_is_known_emoji_font(&face.post_script_name),
            });

            font_id
        }
    }

    #[profiling::function]
    fn layout_line(&mut self, text: &str, font_size: Pixels, font_runs: &[FontRun]) -> LineLayout {
        let mut attrs_list = AttrsList::new(&Attrs::new());
        let symbols = if text.is_ascii() {
            None
        } else {
            let id = self
                .font_system
                .db()
                .faces()
                .find(|face| face.families.iter().any(|family| family.0 == SYMBOLS))
                .map(|face| face.id);
            id.and_then(|id| self.font_system.get_font(id))
        };
        let symbol_map = symbols.as_ref().map(|font| font.as_swash().charmap());
        let mut offs = 0;
        for run in font_runs {
            let loaded_font = self.loaded_font(run.font_id);
            let font = self.font_system.db().face(loaded_font.font.id()).unwrap();
            let end = offs + run.len;

            attrs_list.add_span(
                offs..end,
                &Attrs::new()
                    .metadata(run.font_id.0)
                    .family(Family::Name(&font.families.first().unwrap().0))
                    .stretch(font.stretch)
                    .style(font.style)
                    .weight(font.weight)
                    .font_features(loaded_font.features.clone()),
            );
            if let (Some(symbol_map), Some(run_text)) = (&symbol_map, text.get(offs..end)) {
                let preferred = loaded_font.font.as_swash().charmap();
                let symbol_attrs = Attrs::new()
                    .metadata(run.font_id.0)
                    .family(Family::Name(SYMBOLS))
                    .style(cosmic_text::Style::Normal)
                    .weight(cosmic_text::Weight::NORMAL);
                for (offset, ch) in run_text.char_indices().filter(|(_, ch)| !ch.is_ascii()) {
                    let start = offs + offset;
                    let end = start + ch.len_utf8();
                    if preferred.map(ch) == 0
                        && symbol_map.map(ch) != 0
                        && !text[end..].starts_with('\u{fe0f}')
                    {
                        attrs_list.add_span(start..end, &symbol_attrs);
                    }
                }
            }
            offs = end;
        }

        let line = ShapeLine::new(
            &mut self.font_system,
            text,
            &attrs_list,
            cosmic_text::Shaping::Advanced,
            4,
        );
        let mut layout_lines = Vec::with_capacity(1);
        line.layout_to_buffer(
            &mut self.scratch,
            font_size.0,
            None, // We do our own wrapping
            cosmic_text::Wrap::None,
            None,
            &mut layout_lines,
            None,
        );
        let layout = layout_lines.first().unwrap();

        let mut runs: Vec<ShapedRun> = Vec::new();
        for glyph in &layout.glyphs {
            let mut font_id = FontId(glyph.metadata);
            let mut loaded_font = self.loaded_font(font_id);
            if loaded_font.font.id() != glyph.font_id {
                font_id = self.font_id_for_cosmic_id(glyph.font_id);
                loaded_font = self.loaded_font(font_id);
            }
            let is_emoji = loaded_font.is_known_emoji_font;

            // HACK: Prevent crash caused by variation selectors.
            if glyph.glyph_id == 3 && is_emoji {
                continue;
            }

            let shaped_glyph = ShapedGlyph {
                id: GlyphId(glyph.glyph_id as u32),
                position: point(glyph.x.into(), glyph.y.into()),
                index: glyph.start,
                is_emoji,
            };

            if let Some(last_run) = runs
                .last_mut()
                .filter(|last_run| last_run.font_id == font_id)
            {
                last_run.glyphs.push(shaped_glyph);
            } else {
                runs.push(ShapedRun {
                    font_id,
                    glyphs: vec![shaped_glyph],
                });
            }
        }

        LineLayout {
            font_size,
            width: layout.w.into(),
            ascent: layout.max_ascent.into(),
            descent: layout.max_descent.into(),
            runs,
            len: text.len(),
        }
    }
}

impl TryFrom<&FontFeatures> for CosmicFontFeatures {
    type Error = anyhow::Error;

    fn try_from(features: &FontFeatures) -> Result<Self> {
        let mut result = CosmicFontFeatures::new();
        for feature in features.0.iter() {
            let name_bytes: [u8; 4] = feature
                .0
                .as_bytes()
                .try_into()
                .context("Incorrect feature flag format")?;

            let tag = cosmic_text::FeatureTag::new(&name_bytes);

            result.set(tag, feature.1);
        }
        Ok(result)
    }
}

impl From<RectF> for Bounds<f32> {
    fn from(rect: RectF) -> Self {
        Bounds {
            origin: point(rect.origin_x(), rect.origin_y()),
            size: size(rect.width(), rect.height()),
        }
    }
}

impl From<RectI> for Bounds<DevicePixels> {
    fn from(rect: RectI) -> Self {
        Bounds {
            origin: point(DevicePixels(rect.origin_x()), DevicePixels(rect.origin_y())),
            size: size(DevicePixels(rect.width()), DevicePixels(rect.height())),
        }
    }
}

impl From<Vector2I> for Size<DevicePixels> {
    fn from(value: Vector2I) -> Self {
        size(value.x().into(), value.y().into())
    }
}

impl From<RectI> for Bounds<i32> {
    fn from(rect: RectI) -> Self {
        Bounds {
            origin: point(rect.origin_x(), rect.origin_y()),
            size: size(rect.width(), rect.height()),
        }
    }
}

impl From<Point<u32>> for Vector2I {
    fn from(size: Point<u32>) -> Self {
        Vector2I::new(size.x as i32, size.y as i32)
    }
}

impl From<Vector2F> for Size<f32> {
    fn from(vec: Vector2F) -> Self {
        size(vec.x(), vec.y())
    }
}

impl From<FontWeight> for cosmic_text::Weight {
    fn from(value: FontWeight) -> Self {
        cosmic_text::Weight(value.0 as u16)
    }
}

impl From<FontStyle> for cosmic_text::Style {
    fn from(style: FontStyle) -> Self {
        match style {
            FontStyle::Normal => cosmic_text::Style::Normal,
            FontStyle::Italic => cosmic_text::Style::Italic,
            FontStyle::Oblique => cosmic_text::Style::Oblique,
        }
    }
}

fn font_into_properties(font: &crate::Font) -> font_kit::properties::Properties {
    font_kit::properties::Properties {
        style: match font.style {
            crate::FontStyle::Normal => font_kit::properties::Style::Normal,
            crate::FontStyle::Italic => font_kit::properties::Style::Italic,
            crate::FontStyle::Oblique => font_kit::properties::Style::Oblique,
        },
        weight: font_kit::properties::Weight(font.weight.0),
        stretch: Default::default(),
    }
}

fn face_info_into_properties(
    face_info: &cosmic_text::fontdb::FaceInfo,
) -> font_kit::properties::Properties {
    font_kit::properties::Properties {
        style: match face_info.style {
            cosmic_text::Style::Normal => font_kit::properties::Style::Normal,
            cosmic_text::Style::Italic => font_kit::properties::Style::Italic,
            cosmic_text::Style::Oblique => font_kit::properties::Style::Oblique,
        },
        // both libs use the same values for weight
        weight: font_kit::properties::Weight(face_info.weight.0.into()),
        stretch: match face_info.stretch {
            cosmic_text::Stretch::Condensed => font_kit::properties::Stretch::CONDENSED,
            cosmic_text::Stretch::Expanded => font_kit::properties::Stretch::EXPANDED,
            cosmic_text::Stretch::ExtraCondensed => font_kit::properties::Stretch::EXTRA_CONDENSED,
            cosmic_text::Stretch::ExtraExpanded => font_kit::properties::Stretch::EXTRA_EXPANDED,
            cosmic_text::Stretch::Normal => font_kit::properties::Stretch::NORMAL,
            cosmic_text::Stretch::SemiCondensed => font_kit::properties::Stretch::SEMI_CONDENSED,
            cosmic_text::Stretch::SemiExpanded => font_kit::properties::Stretch::SEMI_EXPANDED,
            cosmic_text::Stretch::UltraCondensed => font_kit::properties::Stretch::ULTRA_CONDENSED,
            cosmic_text::Stretch::UltraExpanded => font_kit::properties::Stretch::ULTRA_EXPANDED,
        },
    }
}

fn check_is_known_emoji_font(postscript_name: &str) -> bool {
    // TODO: Include other common emoji fonts
    postscript_name == "NotoColorEmoji"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_nerd_symbols_resolve_in_pure_and_mixed_lines() {
        let platform = Arc::new(CosmicTextSystem::new());
        let text = crate::TextSystem::new(platform.clone());
        for discover in [false, true] {
            if discover {
                text.load_installed_fonts();
            }
            let symbols = text.resolve_font(&crate::font(SYMBOLS));
            assert_ne!(platform.state.read().system_family, MONOSPACE);
            assert_ne!(platform.state.read().system_family, SYMBOLS);
            for (weight, style) in [
                (FontWeight::NORMAL, FontStyle::Normal),
                (FontWeight::BOLD, FontStyle::Normal),
                (FontWeight::NORMAL, FontStyle::Italic),
                (FontWeight::BOLD, FontStyle::Italic),
            ] {
                let mut font = crate::font(MONOSPACE);
                font.weight = weight;
                font.style = style;
                let mono = text.resolve_font(&font);
                for symbol in ['\u{e0a0}', '\u{f09b}', '\u{f024b}'] {
                    assert!(platform.glyph_for_char(symbols, symbol).is_some());
                    for line in [symbol.to_string(), format!("git {symbol} main")] {
                        let layout = platform.layout_line(
                            &line,
                            crate::px(14.),
                            &[FontRun {
                                len: line.len(),
                                font_id: mono,
                            }],
                        );
                        let index = line.find(symbol).unwrap();
                        let glyph = layout.runs.iter().find_map(|run| {
                            run.glyphs
                                .iter()
                                .find(|glyph| glyph.index == index)
                                .map(|glyph| (run.font_id, glyph))
                        });
                        let (font_id, glyph) = glyph.unwrap();
                        let state = platform.state.read();
                        assert_eq!(
                            state.loaded_font(font_id).font.id(),
                            state.loaded_font(symbols).font.id(),
                            "{line}"
                        );
                        assert_ne!(glyph.id.0, 0);
                    }
                }
            }
        }
    }

    #[test]
    fn direct_ascii_baseline_matches_a_shaped_line() {
        let platform = Arc::new(CosmicTextSystem::new());
        let family = platform.state.read().system_family.clone();
        let text_system = crate::TextSystem::new(platform.clone());
        let font_id = text_system.resolve_font(&crate::font(family));
        let font_size = crate::px(14.);
        let line_height = crate::px(21.);
        let text = "gjpqy";
        let layout = platform.layout_line(
            text,
            font_size,
            &[FontRun {
                len: text.len(),
                font_id,
            }],
        );
        assert!(layout.descent > crate::px(0.));
        let shaped_baseline = (line_height - layout.ascent - layout.descent) / 2. + layout.ascent;
        let direct_baseline = text_system.baseline_offset(font_id, font_size, line_height);
        assert!((direct_baseline - shaped_baseline).0.abs() < 0.01);
    }
}
