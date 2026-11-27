//! Accept inline pixels from a terminal stream without giving it access to local files.
use ghostty_vt::{
    Terminal,
    alloc::{Allocator, Bytes},
    kitty::graphics::{self, DecodePng, DecodedImage},
};
use image::{ImageDecoder, Limits, codecs::png::PngDecoder};
use std::{cell::Cell, io::Cursor};

pub const MAX_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_EDGE: u32 = 4096;

// Browser panes reuse off-screen Kitty strips during scrolling. Their retained
// working set can exceed the separate limits for a PNG or a visible frame.
const MAX_STORAGE_BYTES: u64 = 256 * 1024 * 1024;

struct InlinePng;

impl DecodePng for InlinePng {
    fn decode_png(&mut self, alloc: &Allocator, data: &[u8]) -> Option<DecodedImage> {
        if data.len() as u64 > MAX_BYTES {
            return None;
        }
        let mut decoder = PngDecoder::new(Cursor::new(data)).ok()?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_EDGE);
        limits.max_image_height = Some(MAX_EDGE);
        limits.max_alloc = Some(MAX_BYTES);
        decoder.set_limits(limits).ok()?;
        let (width, height) = decoder.dimensions();
        let pixels = u64::from(width) * u64::from(height);
        if pixels == 0 || pixels > MAX_BYTES / 4 {
            return None;
        }
        let rgba = image::DynamicImage::from_decoder(decoder)
            .ok()?
            .into_rgba8();
        let mut bytes = Bytes::new_with_alloc(alloc, rgba.as_raw().len()).ok()?;
        bytes.copy_from_slice(rgba.as_raw());
        Some(DecodedImage {
            width,
            height,
            data: bytes,
        })
    }
}

pub(super) fn configure(terminal: &mut Terminal) -> anyhow::Result<()> {
    thread_local! {
        static READY: Cell<bool> = const { Cell::new(false) };
    }
    READY.with(|ready| -> anyhow::Result<()> {
        if !ready.get() {
            graphics::set_png_decoder(Some(Box::new(InlinePng)))?;
            ready.set(true);
        }
        Ok(())
    })?;
    terminal
        .set_kitty_image_from_file_allowed(false)?
        .set_kitty_image_temp_file_dir(None)?
        .set_kitty_image_from_shared_mem_allowed(false)?
        .set_kitty_image_storage_limit(MAX_STORAGE_BYTES)?;
    Ok(())
}
