//! First-page and video-frame previews, using the desktop's installed decoders.
use super::{Content, Image, ImageFormat, PREVIEW_LIMIT};
use anyhow::{Context, Result, ensure};
use std::{
    io::{Read, Seek, Write},
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

pub(super) fn thumbnail(bytes: &[u8]) -> Option<Result<Content>> {
    let decoder = if bytes.starts_with(b"%PDF-") {
        "pdftoppm"
    } else if bytes.get(4..8) == Some(b"ftyp")
        || bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"AVI "))
    {
        "ffmpeg"
    } else {
        return None;
    };
    Some(render(bytes, decoder))
}

fn render(bytes: &[u8], decoder: &str) -> Result<Content> {
    let mut input = tempfile::tempfile()?;
    input.write_all(bytes)?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    let mut command = Command::new(decoder);
    if decoder == "pdftoppm" {
        command.args([
            "-q",
            "-f",
            "1",
            "-l",
            "1",
            "-singlefile",
            "-scale-to",
            "1024",
            "-png",
            "-",
        ]);
    } else {
        // Many MOV and MP4 files keep their index at the end. The fd protocol
        // lets the decoder seek within the supplied file without opening other URLs.
        command.args([
            "-nostdin",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "fd",
            "-format_whitelist",
            "mov,matroska,webm,avi",
            "-i",
            "fd:",
            "-frames:v",
            "1",
            "-vf",
            "scale=1024:768:force_original_aspect_ratio=decrease",
            "-threads",
            "1",
            "-c:v",
            "png",
            "-f",
            "image2pipe",
            "pipe:1",
        ]);
    }
    let mut child = command
        .stdin(input)
        .stdout(output.try_clone()?)
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Quick Look needs {decoder} to preview this file"))?;
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(
                status.success(),
                "Could not preview this file with {decoder}"
            );
            break;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Timed out rendering a preview");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    output.rewind()?;
    let mut png = Vec::new();
    output.take(PREVIEW_LIMIT + 1).read_to_end(&mut png)?;
    ensure!(
        png.starts_with(b"\x89PNG\r\n\x1a\n") && png.len() as u64 <= PREVIEW_LIMIT,
        "Decoder returned no usable preview"
    );
    Ok(Content::Image(Arc::new(Image::from_bytes(
        ImageFormat::Png,
        png,
    ))))
}
