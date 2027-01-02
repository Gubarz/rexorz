use anyhow::Result;
use ghostty_vt::{
    Terminal,
    screen::{Screen, TrackedGridRef},
    terminal::{Mode, Point, PointCoordinate, PointSpace},
};
use vte::{Params, Parser, Perform};

// systemd's Bash integration announces a shell context in PROMPT_COMMAND
// and a command context in PS0. Readline enables bracketed paste when it
// takes over. Together these delimit the start of an unmarked prompt.
const PROMPT_START: &[u8] = b"\x1b]133;A;redraw=1\x07\x1b]133;B\x07";
const COMMAND_START: &[u8] = b"\x1b]133;C\x07";
const CONTEXT_START: &[u8] = b"\x1b]3008;start=";

#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle,
    ReadingContext,
    ShellTerminator,
    ShellAnnounced,
    PromptPrefix,
    MarkedInput,
}

#[derive(Default)]
pub(super) struct ShellContext {
    parser: Parser,
    phase: Phase,
    prompt_start: Option<TrackedGridRef>,
    after_line_feed: bool,
    context_prefix_len: usize,
}

impl ShellContext {
    pub(super) fn write(&mut self, term: &mut Terminal, mut bytes: &[u8]) -> Result<()> {
        while !bytes.is_empty() {
            if self.phase == Phase::Idle {
                let (count, found) = self.find_context(bytes);
                term.vt_write(&bytes[..count]);
                bytes = &bytes[count..];
                if found {
                    // ESC starts a new sequence. Prime the observer with the
                    // prefix already delivered to Ghostty, including bytes
                    // received in an earlier message.
                    self.parser = Parser::new();
                    self.parser
                        .advance(&mut Observer::<false>::default(), CONTEXT_START);
                    self.phase = Phase::ReadingContext;
                }
                continue;
            }
            if self.phase == Phase::ShellTerminator {
                // VTE reports an OSC on ESC as well as BEL or cancellation.
                // Only ST or BEL actually completes a UAPI shell context.
                if bytes[0] == b'\\' {
                    self.parser
                        .advance(&mut Observer::<false>::default(), &bytes[..1]);
                    term.vt_write(&bytes[..1]);
                    bytes = &bytes[1..];
                    self.phase = Phase::ShellAnnounced;
                } else {
                    self.phase = Phase::Idle;
                    self.context_prefix_len = 1;
                }
                continue;
            }
            let (count, signal) =
                if matches!(self.phase, Phase::PromptPrefix | Phase::ShellAnnounced) {
                    let mut observer = Observer::<true>::default();
                    let count = self.parser.advance_until_terminated(&mut observer, bytes);
                    (count, observer.signal)
                } else {
                    let mut observer = Observer::<false>::default();
                    let count = self.parser.advance_until_terminated(&mut observer, bytes);
                    (count, observer.signal)
                };
            let (read, remaining) = bytes.split_at(count);
            bytes = remaining;
            term.vt_write(read);
            match signal {
                Some(Signal::Shell) => {
                    self.phase = match read.last() {
                        Some(0x07) => Phase::ShellAnnounced,
                        Some(0x1b) => Phase::ShellTerminator,
                        _ => Phase::Idle,
                    }
                }
                Some(Signal::Paste(true)) if self.phase == Phase::ShellAnnounced => {
                    self.phase = if term.active_screen()? == Screen::Primary
                        && !term.is_cursor_at_prompt()?
                        && term.mode(Mode::BRACKETED_PASTE)?
                        && term.cursor_x()? == 0
                    {
                        self.prompt_start =
                            Some(term.track_grid_ref(Point::Active(PointCoordinate {
                                x: 0,
                                y: u32::from(term.cursor_y()?),
                            }))?);
                        Phase::PromptPrefix
                    } else {
                        Phase::Idle
                    };
                }
                Some(Signal::Text) if self.phase == Phase::PromptPrefix => {
                    self.phase = Phase::MarkedInput
                }
                Some(_) => self.phase = Phase::Idle,
                None => (),
            }
            if !matches!(self.phase, Phase::PromptPrefix | Phase::MarkedInput) {
                self.prompt_start = None;
                self.after_line_feed = false;
            } else if self.phase == Phase::MarkedInput {
                // Readline explicitly wraps a long editing line with LF CR.
                // A normal newline followed by output leaves the edit area.
                if (self.after_line_feed && read.first() != Some(&b'\r'))
                    || memchr::memchr_iter(b'\n', read)
                        .any(|at| read.get(at + 1).is_some_and(|next| *next != b'\r'))
                {
                    self.phase = Phase::Idle;
                    self.prompt_start = None;
                }
                self.after_line_feed = read.last() == Some(&b'\n');
            }
        }
        Ok(())
    }

    // Ordinary output never needs a second VT parse. The prefix contains a
    // single ESC, so only the last ESC can start an incomplete match.
    fn find_context(&mut self, bytes: &[u8]) -> (usize, bool) {
        if self.context_prefix_len != 0 {
            let suffix = &CONTEXT_START[self.context_prefix_len..];
            let count = bytes.len().min(suffix.len());
            if bytes[..count] == suffix[..count] {
                self.context_prefix_len += count;
                if self.context_prefix_len < CONTEXT_START.len() {
                    return (count, false);
                }
                self.context_prefix_len = 0;
                return (count, true);
            }
            self.context_prefix_len = 0;
        }
        if let Some(at) = memchr::memmem::find(bytes, CONTEXT_START) {
            return (at + CONTEXT_START.len(), true);
        }
        let tail = &bytes[bytes.len().saturating_sub(CONTEXT_START.len() - 1)..];
        if let Some(at) = memchr::memrchr(0x1b, tail)
            && CONTEXT_START.starts_with(&tail[at..])
        {
            self.context_prefix_len = tail.len() - at;
        }
        (bytes.len(), false)
    }

    pub(super) fn resize(
        &self,
        term: &mut Terminal,
        cols: u16,
        rows: u16,
        cell_width: u32,
        cell_height: u32,
    ) -> Result<()> {
        let start = match &self.prompt_start {
            Some(anchor)
                if self.phase == Phase::MarkedInput
                    && !self.after_line_feed
                    && term.cols()? != cols
                    && term.is_vt_ground()?
                    && !term.is_cursor_pending_wrap()?
                    && term.active_screen()? == Screen::Primary
                    && !term.is_cursor_at_prompt()?
                    && !term.mode(Mode::ORIGIN)?
                    && !term.mode(Mode::LEFT_RIGHT_MARGIN)? =>
            {
                anchor.point(PointSpace::Active)?
            }
            _ => None,
        };
        let Some(start) = start else {
            return Ok(term.resize(cols, rows, cell_width, cell_height)?);
        };
        let cursor = PointCoordinate {
            x: term.cursor_x()?,
            y: u32::from(term.cursor_y()?),
        };
        if start.x != 0 || start.y > cursor.y || cols < 2 || rows == 0 {
            return Ok(term.resize(cols, rows, cell_width, cell_height)?);
        }
        let old_cols = term.cols()?;
        // A double-width glyph can leave the last column unused.
        let wrapped_rows = u32::from(old_cols.div_ceil(cols - 1));
        let end = start.y + u32::from(rows) / wrapped_rows;
        if cursor.y >= end {
            return Ok(term.resize(cols, rows, cell_width, cell_height)?);
        }
        for y in end..u32::from(term.rows()?) {
            let row = term
                .grid_ref(Point::Active(PointCoordinate { x: 0, y }))?
                .row()?;
            if row.is_styled()?
                || row.is_wrap_continuation()?
                || row.has_kitty_virtual_placeholder()?
            {
                return Ok(term.resize(cols, rows, cell_width, cell_height)?);
            }
            for x in 0..old_cols {
                if term
                    .grid_ref(Point::Active(PointCoordinate { x, y }))?
                    .cell()?
                    .has_text()?
                {
                    return Ok(term.resize(cols, rows, cell_width, cell_height)?);
                }
            }
        }

        // A historical prompt mark would change how CSI 2 J handles scrollback.
        position_cursor(term, start);
        term.vt_write(PROMPT_START);
        position_cursor(term, cursor);
        let resized = term.resize(cols, rows, cell_width, cell_height);
        let cursor = PointCoordinate {
            x: term.cursor_x()?,
            y: u32::from(term.cursor_y()?),
        };
        if let Some(anchor) = &self.prompt_start
            && let Some(start) = anchor.point(PointSpace::Active)?
        {
            position_cursor(term, PointCoordinate { x: 0, y: start.y });
            term.vt_write(COMMAND_START);
            position_cursor(term, cursor);
        }
        Ok(resized?)
    }
}

fn position_cursor(term: &mut Terminal, point: PointCoordinate) {
    term.vt_write(format!("\x1b[{};{}H", point.y + 1, u32::from(point.x) + 1).as_bytes());
}

enum Signal {
    Shell,
    Program,
    Alternate,
    Paste(bool),
    Text,
    Other,
}

#[derive(Default)]
struct Observer<const CHECK_PREFIX: bool> {
    signal: Option<Signal>,
}

impl<const CHECK_PREFIX: bool> Perform for Observer<CHECK_PREFIX> {
    fn osc_dispatch(&mut self, fields: &[&[u8]], _: bool) {
        match fields {
            [b"3008", start, fields @ ..]
                if start
                    .strip_prefix(b"start=")
                    .is_some_and(|id| !id.is_empty()) =>
            {
                self.signal = Some(if fields.contains(&b"type=shell".as_slice()) {
                    Signal::Shell
                } else {
                    Signal::Program
                });
            }
            [b"133" | b"3008", ..] => self.signal = Some(Signal::Other),
            _ if CHECK_PREFIX => self.signal = Some(Signal::Other),
            _ => (),
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediate: &[u8], ignored: bool, final_: char) {
        if !ignored
            && intermediate == b"?"
            && matches!(final_, 'h' | 'l')
            && params.iter().any(|p| matches!(p, [47] | [1047] | [1049]))
        {
            self.signal = Some(Signal::Alternate);
        } else if !ignored
            && intermediate == b"?"
            && matches!(final_, 'h' | 'l')
            && params.len() == 1
            && params.iter().next() == Some(&[2004][..])
        {
            self.signal = Some(Signal::Paste(final_ == 'h'));
        } else if intermediate.is_empty() && matches!(final_, 'H' | 'f' | 'J') {
            self.signal = Some(Signal::Program);
        } else if CHECK_PREFIX && (final_ != 'm' || !intermediate.is_empty() || ignored) {
            self.signal = Some(Signal::Other);
        }
    }

    fn print(&mut self, _: char) {
        if CHECK_PREFIX {
            self.signal.get_or_insert(Signal::Text);
        }
    }

    fn execute(&mut self, _: u8) {
        if CHECK_PREFIX {
            self.signal.get_or_insert(Signal::Other);
        }
    }

    fn esc_dispatch(&mut self, _: &[u8], _: bool, byte: u8) {
        // OSC is dispatched when ESC arrives, before the final ST byte.
        if CHECK_PREFIX && byte != b'\\' {
            self.signal = Some(Signal::Other);
        }
    }

    fn hook(&mut self, _: &Params, _: &[u8], _: bool, _: char) {
        if CHECK_PREFIX {
            self.signal = Some(Signal::Other);
        }
    }

    fn unhook(&mut self) {
        self.signal = Some(Signal::Program);
    }

    #[inline]
    fn terminated(&self) -> bool {
        self.signal.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::{Phase, ShellContext};
    use anyhow::Result;
    use ghostty_vt::{
        Terminal,
        screen::CellSemanticContent,
        terminal::{Options, Point, PointCoordinate},
    };

    const SHELL: &[u8] = b"\x1b]3008;start=id;type=shell\x1b\\";
    const PASTE: &[u8] = b"\x1b[?2004h";

    #[test]
    fn only_shell_and_readline_on_primary_open_a_synthetic_prompt() -> Result<()> {
        for data in [
            [SHELL, &b"\x1b[?2004hplain"[..]].concat(),
            [SHELL, &b"\x1b[?2004h\x1b[35m\xce\xbb"[..]].concat(),
        ] {
            for split in 0..=data.len() {
                let mut t = Terminal::new(Options::default())?;
                let mut ctx = ShellContext::default();
                ctx.write(&mut t, &data[..split])?;
                ctx.write(&mut t, &data[split..])?;
                assert!(ctx.phase == Phase::MarkedInput && !t.is_cursor_at_prompt()?);
            }
        }
        for data in [
            [PASTE, b"tool output"].concat(),
            [b"\x1b[?1049h".as_slice(), SHELL, PASTE, b"editor"].concat(),
            [b"prefix", SHELL, PASTE, b"> "].concat(),
            [b"\x1b]3008;type=shell;start=abc\x07", PASTE, b"output"].concat(),
            [b"\x1b]3008;start=abc;type=shell\x18", PASTE, b"output"].concat(),
            [b"\x1b]3008;start=abc;type=shell", PASTE, b"output"].concat(),
            [b"\x1b]3008;start=id;type=command\x07", PASTE, b"output"].concat(),
            // tmux quotes ESC bytes inside its DCS passthrough envelope.
            // Its encoded payload is not a direct Readline boundary.
            b"\x1bPtmux;\x1b\x1b]3008;start=id;type=shell\x1b\x1b\\\x1b\\\x1bPtmux;\x1b\x1b[?2004h\x1b\\output".to_vec(),
            [SHELL, b"output returns first\r\n", PASTE, b"output"].concat(),
            [SHELL, b"\x1b]133;A;redraw=0\x07", PASTE, b"theme"].concat(),
            [SHELL, PASTE, b"\x1b[35m\x1b]133;A;redraw=0\x1b\\theme"].concat(),
            [b"\x1b]133;A\x07".as_slice(), SHELL, PASTE, b"theme"].concat(),
        ] {
            let mut t = Terminal::new(Options::default())?;
            let mut ctx = ShellContext::default();
            for byte in data.chunks(1) {
                ctx.write(&mut t, byte)?;
            }
            assert!(ctx.phase == Phase::Idle, "unexpected fallback for {data:?}");
        }
        Ok(())
    }

    #[test]
    fn foreground_controls_close_only_the_synthetic_mark() -> Result<()> {
        for control in [
            &b"\x1b[?2004l"[..],
            b"\x1b]3008;start=id;type=command\x1b\\",
            b"\x1b]3008;start=id;type=command\x07",
            b"\x1bP+q544e\x1b\\",
            b"\x1b[?1049h\x1b[?2004h\x1b[?1049l",
        ] {
            let mut ctx = ShellContext::default();
            let mut t = Terminal::new(Options::default())?;
            ctx.write(&mut t, &[SHELL, PASTE, b"user> "].concat())?;
            assert!(!t.is_cursor_at_prompt()?);
            for byte in control.chunks(1) {
                ctx.write(&mut t, byte)?;
            }
            ctx.write(&mut t, b"x")?;
            assert!(ctx.phase == Phase::Idle);
            assert_eq!(t.cursor_x()?, 7, "unexpected output after {control:?}");
            let cell = t
                .grid_ref(Point::Active(PointCoordinate { x: 6, y: 0 }))?
                .cell()?;
            assert_eq!(
                cell.semantic_content()?,
                CellSemanticContent::Output,
                "{control:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn shrinking_a_wrapped_prompt_does_not_leave_a_synthetic_history_mark() -> Result<()> {
        use ghostty_vt::screen::RowSemanticPrompt;
        let mut terminal = Terminal::new(Options {
            cols: 12,
            rows: 4,
            ..Default::default()
        })?;
        let mut shell = ShellContext::default();
        shell.write(
            &mut terminal,
            &[SHELL, PASTE, b"test> echo a longer input"].concat(),
        )?;
        assert!(shell.phase == Phase::MarkedInput);
        shell.resize(&mut terminal, 4, 2, 8, 16)?;
        let bar = terminal.scrollbar()?;
        assert!(bar.total > bar.len);
        for y in 0..u32::try_from(bar.total)? {
            let row = terminal
                .grid_ref(Point::Screen(PointCoordinate { x: 0, y }))?
                .row()?;
            assert_eq!(row.semantic_prompt()?, RowSemanticPrompt::None);
        }
        Ok(())
    }

    #[test]
    fn shrinking_with_wide_input_or_content_below_the_cursor_keeps_natural_reflow() -> Result<()> {
        for (cols, input, below) in [
            (3, "界界界界界", ""),
            (5, "prompt> ", "\x1b[3;1Hbackground\x1b[1;9H"),
        ] {
            let options = || Options {
                cols: 12,
                rows: 5,
                ..Default::default()
            };
            let mut terminal = Terminal::new(options())?;
            let mut reference = Terminal::new(options())?;
            let mut shell = ShellContext::default();
            let stream = [SHELL, PASTE, input.as_bytes()].concat();
            shell.write(&mut terminal, &stream)?;
            terminal.vt_write(below.as_bytes());
            reference.vt_write(&stream);
            reference.vt_write(below.as_bytes());
            assert!(shell.phase == Phase::MarkedInput);
            shell.resize(&mut terminal, cols, 4, 8, 16)?;
            reference.resize(cols, 4, 8, 16)?;
            assert_eq!(
                &*ghostty_vt::snapshot::encode(&terminal)?,
                &*ghostty_vt::snapshot::encode(&reference)?
            );
        }
        Ok(())
    }

    #[test]
    fn foreground_clear_after_readline_resize_preserves_rows_and_scrollback() -> Result<()> {
        let opts = || Options {
            cols: 53,
            rows: 20,
            ..Default::default()
        };
        let mut t = Terminal::new(opts())?;
        let mut reference = Terminal::new(opts())?;
        let mut ctx = ShellContext::default();
        let cmd = b"root@fedora:~# exec bash --noprofile --norc -c 'while read line; do printf %s file; done'";
        let start = [SHELL, PASTE, cmd].concat();
        ctx.write(&mut t, &start)?;
        reference.vt_write(&start);
        ctx.resize(&mut t, 58, 20, 8, 16)?;
        reference.resize(58, 20, 8, 16)?;
        let redraw = [b"\r\x1b[K\r\x1b[A\x1b[K\r".as_slice(), cmd].concat();
        let program = b"\r\n\x1b[?2004l\r\x1b]3008;start=cmd;type=command\x1b\\\x1b[2J\x1b[3;1Hsample\r\nbold\r\nitalic\r\nascii\r\nlast\r\n";
        ctx.write(&mut t, &redraw)?;
        ctx.write(&mut t, program)?;
        reference.vt_write(&redraw);
        reference.vt_write(program);
        for cols in [39, 53] {
            ctx.resize(&mut t, cols, 20, 8, 16)?;
            reference.resize(cols, 20, 8, 16)?;
            let bar = t.scrollbar()?;
            let expected = reference.scrollbar()?;
            assert_eq!((bar.total, bar.offset), (expected.total, expected.offset));
            assert_eq!((t.cursor_x()?, t.cursor_y()?), (0, 7));
            let row = Point::Active(PointCoordinate { x: 0, y: 2 });
            let mut chars = [' '; 1];
            assert_eq!(t.grid_ref(row)?.graphemes(&mut chars)?, 1);
            assert_eq!(chars[0], 's');
        }
        Ok(())
    }

    #[test]
    fn asynchronous_output_and_partial_vt_survive_a_resize() -> Result<()> {
        for output in [
            b"\r\nbackground job finished\r\n".as_slice(),
            b"\x1b[2J\x1b[3;1Hbackground job finished",
            b"\x1b[3;1Hbackground job finished",
            b"\x1b[35",
        ] {
            let opts = || Options {
                cols: 32,
                rows: 12,
                ..Default::default()
            };
            let mut t = Terminal::new(opts())?;
            let mut reference = Terminal::new(opts())?;
            let mut ctx = ShellContext::default();
            let stream = [SHELL, PASTE, b"user> ", output].concat();
            for byte in stream.chunks(1) {
                ctx.write(&mut t, byte)?;
            }
            reference.vt_write(&stream);
            ctx.resize(&mut t, 24, 12, 8, 16)?;
            reference.resize(24, 12, 8, 16)?;
            ctx.write(&mut t, b"mDone")?;
            reference.vt_write(b"mDone");
            assert_eq!(
                &*ghostty_vt::snapshot::encode(&t)?,
                &*ghostty_vt::snapshot::encode(&reference)?
            );
        }
        Ok(())
    }

    #[test]
    fn saved_cursor_and_right_edge_wrap_survive_readline_resize() -> Result<()> {
        let mut t = Terminal::new(Options {
            cols: 8,
            rows: 12,
            ..Default::default()
        })?;
        let mut ctx = ShellContext::default();
        t.vt_write(b"\x1b[2;3H\x1b7\x1b[4;1H");
        ctx.write(&mut t, &[SHELL, PASTE, b"12345678"].concat())?;
        assert!(t.is_cursor_pending_wrap()?);
        ctx.resize(&mut t, 4, 12, 8, 16)?;
        assert!(t.is_cursor_pending_wrap()?);
        ctx.write(&mut t, b"\r\x1b[K\r1234\r\n\r5678")?;
        assert!(t.is_cursor_pending_wrap()?);
        ctx.write(&mut t, b"9")?;
        assert_eq!(t.cursor_x()?, 1);
        t.vt_write(b"\x1b8");
        assert_eq!((t.cursor_x()?, t.cursor_y()?), (2, 1));
        Ok(())
    }
}
