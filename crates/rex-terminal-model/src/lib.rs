//! Ghostty terminal replicas restored from Rex snapshots and live streams.

pub mod copy;
pub mod grid;
#[cfg(feature = "interactive")]
pub mod inline_images;
pub mod search;
pub mod selection;
mod shell_context;
mod stream;

use anyhow::{Context, Result, ensure};
use ghostty_vt::{
    Terminal,
    fmt::{Formatter, FormatterOptions},
    screen::{RowSemanticPrompt, Screen},
    selection::Selection,
    snapshot::{Decoder, Progress},
    style::{Palette, RgbColor},
    terminal::{
        CompressionMode, CompressionResult, Event, Point, PointCoordinate, ProgressState,
        ScrollViewport,
    },
};
use shell_context::ShellContext;
use stream::{StreamEvent, StreamParser};

const PREFIX: &[u8; 10] = b"GHOSTSNP\x01\x00";
const MAX_SNAPSHOT: usize = 256 * 1024 * 1024;

pub fn restore_snapshot(mut decoder: Decoder<'_>) -> ghostty_vt::error::Result<Terminal> {
    decoder.ready()?;
    let mut compress = true;
    while let Some(progress) = decoder.next_page()? {
        if compress
            && matches!(
                progress,
                Progress::Page {
                    screen: Screen::Primary,
                    rows: 1..,
                    ..
                }
            )
        {
            let terminal = decoder
                .terminal_mut()
                .ok_or(ghostty_vt::Error::InvalidValue)?;
            compress = terminal
                .compress(CompressionMode::Incremental)
                .is_ok_and(|result| result != CompressionResult::Unsupported);
        }
    }
    decoder
        .into_terminal()
        .ok_or(ghostty_vt::Error::InvalidValue)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalProgress {
    pub state: ProgressState,
    pub percentage: Option<u8>,
}

impl TerminalProgress {
    fn report(
        previous: Option<Self>,
        state: ProgressState,
        percentage: Option<u8>,
    ) -> Option<Self> {
        let percentage = percentage.map(|value| value.min(100));
        let percentage = match state {
            ProgressState::Remove => return None,
            ProgressState::Indeterminate => None,
            ProgressState::Set => Some(percentage.unwrap_or(0)),
            ProgressState::Error | ProgressState::Pause => {
                percentage.or_else(|| previous.and_then(|progress| progress.percentage))
            }
        };
        Some(Self { state, percentage })
    }
}

pub struct TerminalMirror {
    pending: Vec<u8>,
    next_record: usize,
    terminal: Option<Terminal>,
    stream: StreamParser,
    shell_context: ShellContext,
    exit_code: Option<i64>,
    progress: Option<TerminalProgress>,
    output_revision: u64,
    clipboard_query: Option<u8>,
}

fn clipboard_query_target(reply: &[u8]) -> Option<u8> {
    let target = reply.strip_prefix(b"\x1b]52;")?;
    let target = target
        .strip_suffix(b";\x1b\\")
        .or_else(|| target.strip_suffix(b";\x07"))?;
    match target {
        b"c" | b"" => Some(b'c'),
        b"p" => Some(b'p'),
        _ => None,
    }
}

impl TerminalMirror {
    pub fn new(nonce: u64) -> Self {
        Self {
            pending: Vec::new(),
            next_record: PREFIX.len(),
            terminal: None,
            stream: StreamParser::new(nonce),
            shell_context: ShellContext::default(),
            exit_code: None,
            progress: None,
            output_revision: 0,
            clipboard_query: None,
        }
    }

    #[cfg(feature = "interactive")]
    pub fn take_clipboard_query(&mut self) -> Option<u8> {
        self.clipboard_query.take()
    }

    pub fn is_ready(&self) -> bool {
        self.terminal.is_some()
    }

    pub fn output_revision(&self) -> u64 {
        self.output_revision
    }

    pub fn terminal(&self) -> Option<&Terminal> {
        self.terminal.as_ref()
    }

    pub fn terminal_mut(&mut self) -> Option<&mut Terminal> {
        self.terminal.as_mut()
    }

    pub fn watch_render_holds(
        &mut self,
        callback: ghostty_vt::terminal::RenderHoldFn,
    ) -> Result<()> {
        self.terminal
            .as_mut()
            .context("terminal missing after snapshot")?
            .set_render_hold(Some(callback));
        Ok(())
    }

    /// Release a synchronized redraw whose application never sent the end marker.
    pub fn expire_synchronized_output(&mut self) -> Result<()> {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.set_mode(ghostty_vt::terminal::Mode::SYNC_OUTPUT, false)?;
        }
        Ok(())
    }

    pub fn tick_kitty_animations(&mut self, now_ms: u64) -> Result<Option<u64>> {
        self.terminal
            .as_mut()
            .map(|terminal| terminal.tick_kitty_animations(now_ms))
            .transpose()
            .map(Option::flatten)
            .map_err(Into::into)
    }

    /// Apply local preferences while preserving an application's explicit DECSCUSR style.
    pub fn set_cursor_defaults(
        &mut self,
        style: ghostty_vt::terminal::CursorStyle,
        blink: bool,
    ) -> Result<()> {
        if let Some(term) = &mut self.terminal {
            term.set_default_cursor_style(Some(style))?
                .set_default_cursor_blink(Some(blink))?;
        }
        Ok(())
    }
    /// Scroll the local viewport by terminal rows. Positive deltas move toward live output.
    pub fn scroll_rows(&mut self, delta: isize) {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.scroll_viewport(ScrollViewport::Delta(delta));
        }
    }
    /// Show the oldest retained scrollback.
    pub fn scroll_to_top(&mut self) {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.scroll_viewport(ScrollViewport::Top);
        }
    }

    /// Rejoin the live screen after browsing local scrollback.
    pub fn scroll_to_bottom(&mut self) {
        if let Some(terminal) = self.terminal.as_mut() {
            terminal.scroll_viewport(ScrollViewport::Bottom);
        }
    }

    /// Align the viewport to the nearest OSC 133 shell prompt in the requested direction.
    pub fn jump_prompt(&mut self, previous: bool) -> Result<bool> {
        let Some(terminal) = self.terminal.as_mut() else {
            return Ok(false);
        };
        let bar = terminal.scrollbar()?;
        let offset = u32::try_from(bar.offset)?;
        let total = u32::try_from(bar.total)?;
        let mut row = offset;
        let semantic = |y| {
            terminal
                .grid_ref(Point::Screen(PointCoordinate { x: 0, y }))?
                .row()?
                .semantic_prompt()
        };
        loop {
            row = if previous {
                match row.checked_sub(1) {
                    Some(row) => row,
                    None => return Ok(false),
                }
            } else if row + 1 < total {
                row + 1
            } else {
                return Ok(false);
            };
            // A continuation only starts a prompt when scrollback has lost the
            // primary row or the shell emitted an isolated continuation.
            match semantic(row)? {
                RowSemanticPrompt::Prompt => break,
                RowSemanticPrompt::Continuation
                    if row == 0 || semantic(row - 1)? == RowSemanticPrompt::None =>
                {
                    break;
                }
                _ => (),
            }
        }
        if u64::from(row) >= bar.total.saturating_sub(bar.len) {
            terminal.scroll_viewport(ScrollViewport::Bottom);
        } else {
            terminal.scroll_viewport(ScrollViewport::Row(row as usize));
        }
        Ok(terminal.scrollbar()?.offset != bar.offset)
    }
    pub fn exit_code(&self) -> Option<i64> {
        self.exit_code
    }

    pub fn progress(&self) -> Option<TerminalProgress> {
        self.progress
    }

    pub fn push(&mut self, bytes: &[u8]) -> Result<()> {
        if self.is_ready() {
            return self.live(bytes);
        }
        self.pending.extend_from_slice(bytes);
        let n = self.pending.len().min(PREFIX.len());
        ensure!(
            self.pending[..n] == PREFIX[..n],
            "unsupported Ghostty snapshot magic or version"
        );
        // A v1 record has a little-endian tag, payload size and checksum.
        // Ghostty validates the contents and checksum after the FINISH record.
        while let Some(header) = self.pending.get(self.next_record..self.next_record + 10) {
            let size = u32::from_le_bytes(header[2..6].try_into()?) as usize;
            let end = (self.next_record + 10)
                .checked_add(size)
                .context("invalid snapshot record length")?;
            ensure!(
                end <= MAX_SNAPSHOT,
                "Ghostty snapshot exceeds the 256 MiB limit"
            );
            if self.pending.len() < end {
                return Ok(());
            }
            let done = u16::from_le_bytes(header[..2].try_into()?) == 6;
            self.next_record = end;
            if done {
                let bytes = std::mem::take(&mut self.pending);
                let mut decoder = Decoder::from_slice(&bytes[..end]);
                decoder.set_max_continuation_bytes(1024 * 1024)?;
                let terminal =
                    restore_snapshot(decoder).context("restoring Ghostty terminal snapshot")?;
                #[cfg(feature = "interactive")]
                let terminal = {
                    let mut terminal = terminal;
                    terminal.observe_clipboard_queries()?;
                    inline_images::configure(&mut terminal)?;
                    terminal
                };
                self.terminal = Some(terminal);
                return self.live(&bytes[end..]);
            }
        }
        ensure!(
            self.pending.len() <= MAX_SNAPSHOT,
            "Ghostty snapshot exceeds the 256 MiB limit"
        );
        Ok(())
    }
    fn live(&mut self, bytes: &[u8]) -> Result<()> {
        let term = self
            .terminal
            .as_mut()
            .context("terminal snapshot is incomplete")?;
        self.stream.feed(bytes, |event| {
            match event {
                StreamEvent::Vt(bytes) => {
                    self.output_revision = self.output_revision.wrapping_add(1);
                    self.shell_context.write(term, bytes)?;
                    for event in term.events() {
                        if let Event::PtyWrite(bytes) = &event
                            && let Some(target) = clipboard_query_target(bytes)
                        {
                            self.clipboard_query = Some(target);
                        }
                        if let Event::ProgressReport { state, progress } = event
                            && self.exit_code.is_none()
                        {
                            self.progress =
                                TerminalProgress::report(self.progress, state, progress);
                        }
                    }
                }
                StreamEvent::Resize {
                    cols,
                    rows,
                    cell_width_px,
                    cell_height_px,
                } => {
                    self.shell_context
                        .resize(term, cols, rows, cell_width_px, cell_height_px)?;
                }
                StreamEvent::Theme(theme) => {
                    term.set_default_fg_color(
                        theme
                            .foreground
                            .as_deref()
                            .map(RgbColor::parse)
                            .transpose()?,
                    )?;
                    term.set_default_bg_color(
                        theme
                            .background
                            .as_deref()
                            .map(RgbColor::parse)
                            .transpose()?,
                    )?;
                    term.set_default_cursor_color(
                        theme.cursor.as_deref().map(RgbColor::parse).transpose()?,
                    )?;
                    term.set_default_color_palette(None)?;
                    let mut palette = term.default_color_palette()?;
                    for entry in &theme.palette {
                        let (index, color) = Palette::parse_palette_entry(entry)?;
                        palette.set(index, color);
                    }
                    term.set_default_color_palette(Some(palette))?;
                }
                StreamEvent::ChildExited { exit_code } => {
                    self.exit_code = Some(exit_code);
                    self.progress = None;
                }
            }
            Ok(())
        })
    }

    pub fn viewport(&self) -> Result<String> {
        let t = self
            .terminal
            .as_ref()
            .context("terminal snapshot is incomplete")?;
        let (Some(x), Some(y)) = (t.cols()?.checked_sub(1), t.rows()?.checked_sub(1)) else {
            return Ok(String::new());
        };
        let first = t.grid_ref(Point::Viewport(PointCoordinate { x: 0, y: 0 }))?;
        let last = t.grid_ref(Point::Viewport(PointCoordinate { x, y: u32::from(y) }))?;
        let selection = Selection::new(first, last, false);
        let opts = FormatterOptions::new()
            .with_trim(true)
            .with_selection(&selection);
        let bytes = Formatter::new(t, opts)?.format_alloc()?;
        Ok(std::str::from_utf8(&bytes)?
            .trim_end_matches('\n')
            .to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::{TerminalMirror, clipboard_query_target, restore_snapshot};
    use anyhow::{Context, Result};
    use ghostty_vt::{
        Terminal,
        snapshot::{self, Decoder},
        terminal::{Event, Options, ScrollViewport},
    };

    #[test]
    fn restored_history_matches_plain_decode_through_search_and_resize() -> Result<()> {
        use ghostty_vt::search::Search;

        let mut original = Terminal::new(Options {
            cols: 80,
            rows: 24,
            ..Default::default()
        })?;
        original.set_scrollback_max_bytes(Some(10 * 1024 * 1024))?;
        for i in 0..7_200 {
            original.vt_write(
                format!("\x1b[38;5;{}m{i:06} compile output 0123456789 abcdef 1234567890 ƒΔ 文 /tmp/file\x1b[0m\r\n", 16 + i % 216)
                    .as_bytes(),
            );
        }
        let snapshot = snapshot::encode(&original)?;
        assert!(restore_snapshot(Decoder::from_slice(&snapshot[..snapshot.len() - 1])).is_err());

        let mut plain = Decoder::from_slice(&snapshot).decode()?;
        let mut wire = snapshot.to_vec();
        let live = b"after restore\r\n";
        wire.extend_from_slice(live);
        let mut mirror = TerminalMirror::new(7);
        for bytes in wire.chunks(8191) {
            mirror.push(bytes)?;
        }
        plain.vt_write(live);
        assert!(mirror.viewport()?.ends_with("after restore"));

        let restored = mirror.terminal.as_mut().context("snapshot missing")?;
        for size in [80, 37] {
            restored.resize(size, 24, 8, 16)?;
            plain.resize(size, 24, 8, 16)?;
            for terminal in [&*restored, &plain] {
                let mut search = Search::new(terminal)?;
                search.set_needle(terminal, Some("000070 compile"))?;
                search.run(terminal)?;
                assert_eq!(search.total_matches()?, 1);
            }
            restored.scroll_viewport(ScrollViewport::Top);
            plain.scroll_viewport(ScrollViewport::Top);
            assert_eq!(restored.scrollbar()?.total, plain.scrollbar()?.total);
            assert_eq!(restored.scrollbar()?.offset, plain.scrollbar()?.offset);
            assert!(snapshot::encode(restored)?.as_ref() == snapshot::encode(&plain)?.as_ref());
        }
        Ok(())
    }

    #[test]
    fn replica_distinguishes_clipboard_queries_from_writes() -> Result<()> {
        let mut term = Terminal::new(ghostty_vt::terminal::Options::default())?;
        term.observe_clipboard_queries()?;
        for (command, target) in [
            (b"c;?".as_slice(), Some(b'c')),
            (b"p;?", Some(b'p')),
            (b"c;eA==", None),
        ] {
            for bytes in [b"\x1b]52;".as_slice(), command, b"\x07"] {
                term.vt_write(bytes);
            }
            let events: Vec<_> = term.events().collect();
            let result = events.iter().find_map(|event| match event {
                Event::PtyWrite(bytes) => clipboard_query_target(bytes),
                _ => None,
            });
            assert_eq!(result, target, "{events:?}");
        }
        Ok(())
    }

    #[cfg(feature = "interactive")]
    #[test]
    fn restored_replica_reports_a_clipboard_query_once() -> Result<()> {
        let original = Terminal::new(Options::default())?;
        let mut mirror = TerminalMirror::new(7);
        mirror.push(&snapshot::encode(&original)?)?;
        mirror.push(b"\x1b]52;p;?\x07")?;
        assert_eq!(mirror.take_clipboard_query(), Some(b'p'));
        assert_eq!(mirror.take_clipboard_query(), None);
        Ok(())
    }

    #[test]
    fn osc_progress_transitions_and_exited_child() -> Result<()> {
        use ghostty_vt::terminal::ProgressState::{Error, Indeterminate, Pause, Set};

        let original = Terminal::new(Options::default())?;
        let mut mirror = TerminalMirror::new(7);
        mirror.push(&snapshot::encode(&original)?)?;
        assert_eq!(mirror.progress(), None);
        for (osc, expected) in [
            ("1;", Some((Set, Some(0)))),
            ("1;34", Some((Set, Some(34)))),
            ("2", Some((Error, Some(34)))),
            ("4;76", Some((Pause, Some(76)))),
            ("4", Some((Pause, Some(76)))),
            ("3", Some((Indeterminate, None))),
            ("1;190", Some((Set, Some(100)))),
            ("0", None),
            ("2;12", Some((Error, Some(12)))),
        ] {
            let sequence = format!("\x1b]9;4;{osc}\x07");
            for bytes in sequence.as_bytes().chunks(3) {
                mirror.push(bytes)?;
            }
            assert_eq!(
                mirror.progress().map(|p| (p.state, p.percentage)),
                expected,
                "{osc}"
            );
        }
        mirror.push(b"\x1b_rex1;7;{\"type\":\"child_exited\",\"exit_code\":3}\x1b\\")?;
        assert_eq!(mirror.exit_code(), Some(3));
        assert_eq!(mirror.progress(), None);
        mirror.push(b"\x1b]9;4;1;22\x07")?;
        assert_eq!(mirror.progress(), None);
        Ok(())
    }

    #[test]
    fn jumps_between_osc133_prompts_in_restored_and_live_history() -> Result<()> {
        let mut original = Terminal::new(Options {
            cols: 16,
            rows: 3,
            ..Default::default()
        })?;
        original.vt_write(
            b"old output\r\n\x1b]133;A\x07first> \r\n\x1b]133;P;k=c\x07continue> \x1b]133;B\x07cmd\r\n\x1b]133;C\x07one\r\ntwo\r\n",
        );
        let mut mirror = TerminalMirror::new(7);
        mirror.push(&snapshot::encode(&original)?)?;
        mirror.push(b"\x1b]133;A\x07second> \x1b]133;B\x07cmd\r\n\x1b]133;C\x07three\r\nfour\r\nfive\r\nsix\r\n")?;
        let live = mirror.viewport()?;
        assert!(mirror.jump_prompt(true)?);
        assert!(mirror.viewport()?.starts_with("second>"));
        assert!(mirror.jump_prompt(true)?);
        assert!(mirror.viewport()?.starts_with("first>"));
        assert!(!mirror.jump_prompt(true)?);
        assert!(mirror.jump_prompt(false)?);
        assert!(!mirror.jump_prompt(false)?);
        mirror.push(b"\x1b]133;A\x07third> ")?;
        assert!(mirror.jump_prompt(false)?);
        assert!(mirror.terminal().unwrap().is_viewport_active()?);
        assert!(mirror.viewport()?.contains("third>"));
        assert_ne!(mirror.viewport()?, live);
        Ok(())
    }

    #[test]
    fn unmarked_scrollback_stays_at_its_current_row() -> Result<()> {
        let mut terminal = Terminal::new(Options {
            cols: 12,
            rows: 2,
            ..Default::default()
        })?;
        terminal.vt_write(b"$ ordinary\r\noutput\r\nmore\r\n");
        let mut mirror = TerminalMirror::new(3);
        mirror.push(&snapshot::encode(&terminal)?)?;
        mirror.scroll_rows(-1);
        let initial = mirror.viewport()?;
        assert!(!mirror.jump_prompt(true)?);
        assert!(!mirror.jump_prompt(false)?);
        assert_eq!(mirror.viewport()?, initial);
        Ok(())
    }

    const SHELL: &[u8] = b"\x1b]3008;start=a;pid=123;type=shell;cwd=/root\x1b\\";
    const PASTE: &[u8] = b"\x1b[?2004h";
    const INPUT: &[u8] = b"\x1b[35mroot@fedora\x1b[0m:~# printf abc";

    #[test]
    fn systemd_prompt_survives_readline_erase_at_the_old_width() -> Result<()> {
        let mut original = Terminal::new(Options {
            cols: 60,
            rows: 10,
            ..Default::default()
        })?;
        original.vt_write(b"earlier output\r\n");
        let snapshot = snapshot::encode(&original)?;
        let narrow = b"\x1b_rex1;7;{\"type\":\"resize\",\"cols\":10,\"rows\":10}\x1b\\";
        let wide = b"\x1b_rex1;7;{\"type\":\"resize\",\"cols\":60,\"rows\":10}\x1b\\";
        // Readline clears only one row when the old 60-column line fits.
        // After reflow onto three rows, that leaves two prompt fragments.
        let stream = [
            SHELL,
            PASTE,
            INPUT,
            narrow,
            b"\r\x1b[K\r",
            INPUT,
            wide,
            b"\r\x1b[K\r\x1b[A\x1b[K\r\x1b[A\x1b[K\r",
            INPUT,
            b"\x08\x08XY\r\n\x1b[?2004l\rresult\r\n",
            SHELL,
            PASTE,
            b"next> ",
        ]
        .concat();
        for chunk_size in [1, 2, 7, 64, stream.len()] {
            let mut mirror = TerminalMirror::new(7);
            mirror.push(&snapshot)?;
            for bytes in stream.chunks(chunk_size) {
                mirror.push(bytes)?;
            }
            assert_eq!(
                mirror.viewport()?,
                "earlier output\nroot@fedora:~# printf aXY\nresult\nnext>"
            );
            let t = mirror.terminal().unwrap();
            assert_eq!(t.cursor_x()?, 6);
            assert!(!t.is_cursor_at_prompt()?);
        }
        Ok(())
    }

    #[test]
    fn mid_prompt_reattach_waits_for_a_real_boundary() -> Result<()> {
        let mut original = Terminal::new(Options {
            cols: 60,
            rows: 4,
            ..Default::default()
        })?;
        original.vt_write(b"\x1b[?2004hprevious> ");
        let mut mirror = TerminalMirror::new(7);
        mirror.push(&snapshot::encode(&original)?)?;
        mirror.push(b"unmarked\r\n\x1b[?2004l\routput\r\n")?;
        assert!(!mirror.terminal().unwrap().is_cursor_at_prompt()?);
        mirror.push(&[SHELL, PASTE, b"current> "].concat())?;
        assert!(!mirror.terminal().unwrap().is_cursor_at_prompt()?);
        assert_eq!(mirror.viewport()?, "previous> unmarked\noutput\ncurrent>");
        Ok(())
    }
}
