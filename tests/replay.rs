use anyhow::Result;
use ghostty_vt::{
    screen::Screen,
    style::{PaletteIndex, StyleColor},
    terminal::{Point, PointCoordinate},
};
use rex_client::terminal::TerminalMirror;

// Captured from the data socket of an isolated Rex 2506 server. The synthetic
// program wrote 40 numbered lines, entered the alternate screen, wrote bold
// blue "snapshot  界", moved to row 4 column 8, and began an SGR with ESC [ 31.
const SNAPSHOT: &[u8] = include_bytes!("fixtures/rex-2506.ghostsnp");

#[test]
fn real_snapshot_with_trailing_vt() -> Result<()> {
    for split in [0, 1, 9, 10, SNAPSHOT.len() / 2, SNAPSHOT.len() - 1] {
        let mut mirror = TerminalMirror::new(42);
        mirror.push(&SNAPSHOT[..split])?;
        assert!(!mirror.is_ready());

        let mut final_chunk = SNAPSHOT[split..].to_vec();
        final_chunk.extend_from_slice(b"mR");
        mirror.push(&final_chunk)?;
        assert!(mirror.is_ready());
        assert_eq!(mirror.viewport()?, "snapshot  界\n\n\n       R");
        let terminal = mirror.terminal().unwrap();
        assert_eq!(terminal.active_screen()?, Screen::Alternate);
        assert_eq!((terminal.cursor_x()?, terminal.cursor_y()?), (8, 3));
        let first = terminal
            .grid_ref(Point::Viewport(PointCoordinate { x: 0, y: 0 }))?
            .style()?;
        assert!(first.bold);
        assert_eq!(first.fg_color, StyleColor::Palette(PaletteIndex(4)));
        let continued = terminal
            .grid_ref(Point::Viewport(PointCoordinate { x: 7, y: 3 }))?
            .style()?;
        assert_eq!(continued.fg_color, StyleColor::Palette(PaletteIndex(1)));

        mirror.push(b"\x1b[?1049l")?;
        let viewport = mirror.viewport()?;
        assert!(viewport.contains("history-39"));
        assert!(!viewport.contains("history-00"));
        assert_eq!(mirror.terminal().unwrap().scrollback_rows()?, 17);
        mirror.scroll_rows(-17);
        assert!(mirror.viewport()?.contains("history-00"));
        assert!(!mirror.terminal().unwrap().is_viewport_active()?);
        mirror.scroll_to_bottom();
        assert!(mirror.terminal().unwrap().is_viewport_active()?);
        assert_eq!(mirror.viewport()?, viewport);
    }
    Ok(())
}

#[test]
fn data_stream_applies_rex_resize_at_its_position() -> Result<()> {
    let mut mirror = TerminalMirror::new(42);
    mirror.push(SNAPSHOT)?;
    for byte in b"mR\x1b_rex1;42;{\"type\":\"resize\",\"cols\":60,\"rows\":16}\x1b\\\x1b[16;60HX" {
        mirror.push(std::slice::from_ref(byte))?;
    }
    let terminal = mirror.terminal().unwrap();
    assert_eq!((terminal.cols()?, terminal.rows()?), (60, 16));
    assert!(mirror.viewport()?.ends_with('X'));
    Ok(())
}

#[test]
#[ignore = "run in release mode to measure terminal output processing"]
fn terminal_stream_throughput() -> Result<()> {
    use std::{fmt::Write, time::Instant};

    let mut redraw = String::new();
    let mut log = String::new();
    for row in 0..24 {
        write!(redraw, "\x1b[{};1H", row + 1)?;
        for col in 0..20 {
            write!(redraw, "\x1b[3{}m{row:02}:{col:02} ", col % 8)?;
        }
        redraw.push_str("\x1b[0m");
        writeln!(
            log,
            "\x1b[38;5;81m2026-11-21 23:44:{row:02}\x1b[0m \x1b[32mINFO\x1b[0m  request_id=de601b7f1c4439a2 route=/api/session/status status=200"
        )?;
    }

    for (name, frame) in [("full-screen redraws", redraw), ("colored logs", log)] {
        let wire = frame.repeat(1_800);
        let mut mirror = TerminalMirror::new(42);
        mirror.push(SNAPSHOT)?;
        mirror.push(b"m\x1b[2J\x1b[H")?;
        let start = Instant::now();
        for chunk in wire.as_bytes().chunks(16 * 1024) {
            mirror.push(chunk)?;
        }
        let elapsed = start.elapsed();
        assert!(!mirror.viewport()?.is_empty());
        eprintln!("{name}: {} bytes in {elapsed:.2?}", wire.len());
    }
    Ok(())
}
