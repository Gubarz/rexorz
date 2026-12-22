//! Snapshot Ghostty's inline image placements on the terminal worker.
use super::CellMetrics;
use anyhow::{Context, Result};
use ghostty_vt::{
    Terminal,
    kitty::graphics::{Image, ImageFormat},
    render::{ImageIterator, ImageLayer, ImagePlacement, KittyPlacementKind, Snapshot},
};
use gpui::{Bounds, Corners, Pixels, Point, RenderImage, Window, point, size};
use image::{Frame, RgbaImage};
use rex_client::terminal::inline_images::{MAX_BYTES, MAX_EDGE};
use std::{collections::HashMap, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct ImageKey {
    alternate: bool,
    id: u32,
    generation: u64,
    crop: [u32; 4],
}

pub(super) struct Images {
    placements: ImageIterator,
    previous: HashMap<ImageKey, Arc<RenderImage>>,
    last_generation: Option<u64>,
    last_frame: ImageFrame,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ImageFrame {
    items: Arc<[(ImagePlacement, Arc<RenderImage>)]>,
    pixels_per_cell: [f32; 2],
}

impl Images {
    pub(super) fn new() -> Result<Self> {
        Ok(Self {
            placements: ImageIterator::new()?,
            previous: HashMap::new(),
            last_generation: None,
            last_frame: ImageFrame::default(),
        })
    }

    pub(super) fn clear_cache(&mut self) {
        self.previous.clear();
        self.last_generation = None;
        self.last_frame = ImageFrame::default();
    }

    pub(super) fn capture(
        &mut self,
        terminal: &Terminal,
        snapshot: &Snapshot<'_>,
        cols: u16,
        rows: u16,
        alternate: bool,
    ) -> Result<ImageFrame> {
        let generation = snapshot.image_placements_generation()?;
        if self.last_generation == Some(generation) {
            if self.last_frame.items.is_empty() {
                return Ok(ImageFrame::default());
            }
            let pixels_per_cell = [
                (terminal.width_px()? as f32 / f32::from(cols.max(1))).max(1.),
                (terminal.height_px()? as f32 / f32::from(rows.max(1))).max(1.),
            ];
            if self.last_frame.pixels_per_cell != pixels_per_cell {
                self.last_frame.pixels_per_cell = pixels_per_cell;
            }
            return Ok(self.last_frame.clone());
        }
        let mut iter = self.placements.update(snapshot)?;
        let Some(first) = iter.next() else {
            self.previous.clear();
            self.last_generation = Some(generation);
            self.last_frame = ImageFrame::default();
            return Ok(ImageFrame::default());
        };
        let storage = terminal.kitty_graphics()?;
        let mut images: HashMap<_, Arc<RenderImage>> = HashMap::new();
        let mut items = Vec::new();
        let mut remaining = MAX_BYTES;
        let cell_height = terminal.height_px()? / u32::from(rows.max(1));
        let mut placements = std::iter::once(first)
            .chain(std::iter::from_fn(|| iter.next()))
            .flatten()
            .take(1024)
            .peekable();
        while let Some(mut placement) = placements.next() {
            while let Some(next) = placements.peek() {
                if !join_virtual_row(&mut placement, next, cell_height) {
                    break;
                }
                placements.next();
            }
            let key = ImageKey {
                alternate,
                id: placement.image_id,
                generation: placement.image_generation,
                crop: [
                    placement.source_x,
                    placement.source_y,
                    placement.source_width,
                    placement.source_height,
                ],
            };
            let [_, _, width, height] = key.crop;
            if !(1..=MAX_EDGE).contains(&width)
                || !(1..=MAX_EDGE).contains(&height)
                || placement.pixel_width == 0
                || placement.pixel_height == 0
            {
                continue;
            }
            let render = if let Some(render) = images.get(&key) {
                render.clone()
            } else {
                let bytes = u64::from(width)
                    .saturating_mul(u64::from(height))
                    .saturating_mul(4);
                if bytes > remaining {
                    continue;
                }
                let render = self.previous.get(&key).cloned().or_else(|| {
                    let source = storage.image(key.id)?;
                    render_crop(&source, key.crop).ok().flatten()
                });
                let Some(render) = render else { continue };
                remaining -= bytes;
                images.insert(key, render.clone());
                render
            };
            items.push((placement, render));
        }
        // The snapshot returns Kitty placements in storage order. Draw higher
        // z-indices on top, with image ID breaking ties as Kitty specifies.
        items.sort_by_key(|(placement, _)| (placement.z, placement.image_id));
        self.previous = images;
        let frame = ImageFrame {
            items: items.into(),
            pixels_per_cell: [
                (terminal.width_px()? as f32 / f32::from(cols.max(1))).max(1.),
                (terminal.height_px()? as f32 / f32::from(rows.max(1))).max(1.),
            ],
        };
        self.last_generation = Some(generation);
        self.last_frame = frame.clone();
        Ok(frame)
    }
}

// Ghostty emits one strip per placeholder row. Sampling each strip separately
// blends its edges with the atlas padding when the image is scaled.
fn join_virtual_row(image: &mut ImagePlacement, next: &ImagePlacement, cell_height: u32) -> bool {
    if image.kind != KittyPlacementKind::Virtual
        || next.kind != image.kind
        || image.image_id != next.image_id
        || image.image_generation != next.image_generation
        || image.placement_id != next.placement_id
        || image.layer != next.layer
        || image.z != next.z
        || image.viewport_col != next.viewport_col
        || image.viewport_row.checked_add_unsigned(image.grid_rows) != Some(next.viewport_row)
        || image.cell_offset_x != next.cell_offset_x
        || image.pixel_width != next.pixel_width
        || image.source_x != next.source_x
        || image.source_width != next.source_width
        || next.cell_offset_y != 0
        || image.cell_offset_y + image.pixel_height != image.grid_rows * cell_height
    {
        return false;
    }
    // The source offset and height round independently at fractional scales.
    let bottom = next.source_y + next.source_height;
    if next.source_y.abs_diff(image.source_y + image.source_height) > 1
        || next.source_y < image.source_y
        || bottom - image.source_y > MAX_EDGE
    {
        return false;
    }
    image.source_height = bottom - image.source_y;
    image.pixel_height += next.pixel_height;
    image.grid_rows += next.grid_rows;
    true
}

fn render_crop(source: &Image<'_>, crop: [u32; 4]) -> Result<Option<Arc<RenderImage>>> {
    let [left, top, width, height] = crop;
    let (source_width, source_height) = (source.width()?, source.height()?);
    if left.saturating_add(width) > source_width || top.saturating_add(height) > source_height {
        return Ok(None);
    }
    let format = source.format()?;
    let channels = match format {
        ImageFormat::Rgba => 4,
        ImageFormat::Rgb => 3,
        ImageFormat::GrayAlpha => 2,
        ImageFormat::Gray => 1,
        _ => return Ok(None),
    };
    let stride = source_width as usize * channels;
    let raw = source.data()?;
    if stride.checked_mul(source_height as usize) != Some(raw.len()) {
        return Ok(None);
    }
    let mut bgra = Vec::with_capacity(width as usize * height as usize * 4);
    for row in top..top + height {
        let start = row as usize * stride + left as usize * channels;
        let end = start + width as usize * channels;
        for pixel in raw[start..end].chunks_exact(channels) {
            let (r, g, b, a) = match *pixel {
                [r, g, b, a] => (r, g, b, a),
                [r, g, b] => (r, g, b, 255),
                [gray, a] => (gray, gray, gray, a),
                [gray] => (gray, gray, gray, 255),
                _ => unreachable!(),
            };
            bgra.extend_from_slice(&[b, g, r, a]);
        }
    }
    let buffer =
        RgbaImage::from_raw(width, height, bgra).context("invalid cropped terminal image")?;
    Ok(Some(Arc::new(RenderImage::new([Frame::new(buffer)]))))
}

impl ImageFrame {
    pub(super) fn paint(
        &self,
        layer: ImageLayer,
        origin: Point<Pixels>,
        cells: CellMetrics,
        window: &mut Window,
    ) {
        let [source_width, source_height] = self.pixels_per_cell;
        for (placement, render) in self.items.iter().filter(|(item, _)| item.layer == layer) {
            let x = placement.viewport_col as f32 + placement.cell_offset_x as f32 / source_width;
            let y = placement.viewport_row as f32 + placement.cell_offset_y as f32 / source_height;
            let rect = Bounds::new(
                origin + point(cells.width * x, cells.height * y),
                size(
                    cells.width * (placement.pixel_width as f32 / source_width),
                    cells.height * (placement.pixel_height as f32 / source_height),
                ),
            );
            let _ = window.paint_image(rect, Corners::default(), render.clone(), 0, false);
        }
    }

    pub(super) fn release_previous(&self, previous: &Self, window: &mut Window) {
        if Arc::ptr_eq(&self.items, &previous.items) {
            return;
        }
        for (_, expired) in previous.items.iter() {
            if !self
                .items
                .iter()
                .any(|(_, image)| Arc::ptr_eq(image, expired))
            {
                let _ = window.drop_image(expired.clone());
            }
        }
    }
}

#[cfg(test)]
#[test]
fn scaled_virtual_rows_share_a_crop_but_gaps_split_the_image() -> Result<()> {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ghostty_vt::terminal::Options;
    let mut term = Terminal::new(Options {
        cols: 40,
        rows: 16,
        ..Default::default()
    })?;
    term.resize(40, 16, 8, 16)?;
    term.set_kitty_image_storage_limit(1_000_000)?;
    let pixels = STANDARD.encode(vec![128u8; 130 * 90 * 3]);
    term.vt_write(
        format!("\x1b_Ga=T,f=24,i=1,s=130,v=90,c=33,r=7,U=1,q=2;{pixels}\x1b\\").as_bytes(),
    );
    let marks = "\u{305}\u{30d}\u{30e}\u{310}\u{312}\u{33d}\u{33e}";
    let rest = "\u{10eeee}".repeat(32);
    for mark in marks.chars() {
        term.vt_write(format!("\x1b[38;5;1m\u{10eeee}{mark}\u{305}{rest}\r\n").as_bytes());
    }
    let mut renderer = super::GridRenderer::new()?;
    let frame = renderer.capture(&term)?;
    assert_eq!(frame.images.items.len(), 1);
    let placement = frame.images.items[0].0;
    assert_eq!((placement.source_height, placement.pixel_height), (90, 112));
    term.vt_write(b"\x1b[4;1H\x1b[2K");
    let frame = renderer.capture(&term)?;
    assert_eq!(frame.images.items.len(), 2);
    Ok(())
}
