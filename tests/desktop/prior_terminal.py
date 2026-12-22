"""Real PTY, OS clipboard, native keymap, and rendered terminal settings checks."""

from concurrent.futures import ThreadPoolExecutor
import fcntl
import os
import shlex
import time

from PIL import ImageChops
from Xlib import X

from harness import settled_grid


def raw_terminal(w, body):
    """Replace the current shell and record all subsequent keyboard bytes verbatim."""
    script = w.directory / "terminal-test.py"
    received = w.directory / "terminal-input"
    fifo = w.directory / "terminal-output"
    os.mkfifo(fifo)
    script.write_text(
        "import os,tty,select\ntty.setraw(0)\nlog=open("
        + repr(str(received))
        + ",'ab',buffering=0)\n"
        + body
        + "\nfifo=os.open("
        + repr(str(fifo))
        + ",os.O_RDWR)\n"
        + "while True:\n for source in select.select([0,fifo],[],[])[0]:\n"
        + "  data=os.read(source,4096)\n  if source==0: log.write(data)\n  else: os.write(1,data)\n"
    )
    w.rex(
        "send",
        "-s",
        w.session,
        "-b",
        w.block(),
        "exec python3 " + shlex.quote(str(script)) + "\n",
    )
    w.until("raw terminal ready", received.exists)
    return received


def color_mask(w, color):
    from PIL import Image

    delta = ImageChops.difference(w.screenshot(), Image.new("RGB", (930, 610), color))
    red, green, blue = delta.split()
    return ImageChops.lighter(ImageChops.lighter(red, green), blue).point(
        lambda n: 255 if n == 0 else 0
    )


def terminal(w):
    first = (103, 56, 130)
    last = (46, 123, 94)
    link_path = w.directory / "copy-cursor-fixture.txt"
    link_path.write_text("Copy cursor file preview fixture\n")
    received = raw_terminal(
        w,
        f"""
lines=['\\x1b[48;2;103;56;130mTOPX123X456X789\\x1b[0m','FIRST needle α']
lines += [{str(link_path)!r}]
lines += [f'history line {{n:03}}' for n in range(85)]
lines += ['SECOND needle β','\\x1b[48;2;46;123;94mTAIL-ROW\\x1b[0m']
os.write(1, ('\\x1b[?2004h\\x1b[2J\\x1b[3J\\x1b[H'+'\\r\\n'.join(lines)).encode())
""",
    )

    def visible(color):
        return bool(color_mask(w, color).getbbox())

    w.until("live terminal output", lambda: visible(last))
    w.action("client.scroll.page_up")
    w.until("keyboard page up moves tail outside viewport", lambda: not visible(last))
    w.action("client.scroll.page_down")
    w.until("keyboard page down restores shell tail", lambda: visible(last))
    w.passed("client.scroll.page_up", "client.scroll.page_down")

    w.key("Control_L", "Shift_L", "Home")
    w.until("Ctrl+Shift+Home scrolls to the oldest row", lambda: visible(first))
    w.key("Control_L", "Shift_L", "End")
    w.until("Ctrl+Shift+End returns to live output", lambda: visible(last))
    w.action("client.scroll.lines", count=-1)
    w.until("scroll back one line", lambda: not visible(last))
    w.action("client.scroll.lines", count=1)
    w.until("scroll forward one line", lambda: visible(last))
    w.action("client.scroll.pages", count=-0.5)
    w.until("scroll back half a page", lambda: not visible(last))
    w.action("client.scroll.pages", count=0.5)
    w.until("scroll forward half a page", lambda: visible(last))
    w.passed(
        "client.scroll.top",
        "client.scroll.bottom",
        "client.scroll.lines",
        "client.scroll.pages",
    )

    def copy(action, **args):
        w.action("pane.copy_mode." + action, **args)

    def top():
        copy("enter")
        copy("move", motion="history_top")
        w.until("copy mode historical first row", lambda: visible(first))

    def clipboard(expected):
        return w.until(
            "system clipboard contains " + repr(expected),
            lambda: w.read_clipboard(w.display).rstrip("\n") == expected,
        )

    top()
    w.key("Shift_L", "Right")
    w.key("Shift_L", "Right")
    w.key("Return")
    clipboard("TOP")
    w.until("keyboard selection yank restored the viewport", lambda: visible(last))

    top()
    copy("select", mode="char")
    copy("count", digit=3)
    copy("move", motion="right")
    copy("swap_ends")
    copy("move", motion="right")
    copy("yank")
    clipboard("OPX")
    w.until("yank restored live viewport", lambda: visible(last))
    w.passed(
        *(
            "pane.copy_mode." + a
            for a in ("enter", "move", "select", "count", "swap_ends", "yank")
        )
    )

    top()
    copy("find", direction="forward")
    time.sleep(0.18)
    w.key("Shift_L", "x")
    time.sleep(0.12)
    copy("find_again", direction="same")
    copy("copy_to_line_end")
    clipboard("X456X789")
    w.passed(
        "pane.copy_mode.find",
        "pane.copy_mode.find_again",
        "pane.copy_mode.copy_to_line_end",
    )

    top()
    copy("search", direction="forward")
    time.sleep(0.18)
    w.text("needle")
    time.sleep(0.12)
    w.key("Return")
    copy("search_again")
    copy("copy_to_line_end")
    clipboard("needle β")
    w.passed("pane.copy_mode.search", "pane.copy_mode.search_again")
    top()
    copy("exit")
    w.until("copy mode exit restores original grid", lambda: visible(last))
    assert not received.read_bytes()
    w.passed("pane.copy_mode.exit")

    top()
    copy("search", direction="forward", text=link_path.name)
    w.key("Control_L", "p")
    preview = w.until("Copy Mode Quick Look", lambda: w.titled_window("Quick Look"))
    w.dismiss(preview)
    w.until("Copy Mode Quick Look closed", lambda: not w.titled_window("Quick Look"))
    w.window.set_input_focus(X.RevertToParent, X.CurrentTime)
    w.display.sync()
    w.key("Control_L", "o")
    opened = w.until("Copy Mode opened file", lambda: w.titled_window("Quick Look"))
    w.dismiss(opened)
    w.until("Copy Mode opened file closed", lambda: not w.titled_window("Quick Look"))
    w.window.set_input_focus(X.RevertToParent, X.CurrentTime)
    w.display.sync()
    copy("copy_to_line_end")
    clipboard(link_path.name)
    assert not received.read_bytes()
    w.passed("pane.copy_mode.open_link", "pane.copy_mode.preview_link")

    w.action("pane.select_all")
    w.action("pane.copy")
    contents = w.until(
        "entire scrollback is selected and copied",
        lambda: (
            value
            if "TOPX123X456X789" in (value := w.read_clipboard(w.display))
            and "TAIL-ROW" in value
            else None
        ),
    )
    backdrop = w.screenshot().getpixel((45, 475))
    w.action("pane.paste")
    w.until(
        "multiline history paste prompt",
        lambda: w.screenshot().getpixel((45, 475)) != backdrop,
    )
    assert not received.read_bytes()
    w.key("Tab")
    w.key("Return")
    w.until(
        "system clipboard arrives at the PTY",
        lambda: "TOPX123X456X789" in received.read_text()
        and "TAIL-ROW" in received.read_text(),
    )
    assert "history line 040" in contents
    w.passed("pane.select_all", "pane.copy", "pane.paste")

    w.action("client.find.open")
    time.sleep(0.18)
    w.text("needle")
    time.sleep(0.12)
    active_hit = (0xFF, 0xB4, 0x53)
    w.until("find selects one of the two terminal matches", lambda: visible(active_hit))
    previous_hit = color_mask(w, active_hit).getbbox()
    w.action("client.find.next")
    w.until(
        "find next selects match on opposite page",
        lambda: (hit := color_mask(w, active_hit).getbbox())
        and hit[0] != previous_hit[0],
    )
    w.action("client.find.previous")
    w.until(
        "find previous returns to first match",
        lambda: (hit := color_mask(w, active_hit).getbbox())
        and hit[0] == previous_hit[0],
    )
    w.key("Escape")
    w.passed("client.find.open", "client.find.next", "client.find.previous")

    # Use the actual server's merged keymap and named modes. Two nested modes
    # map the same physical key to distinct bytes observable at the remote PTY.
    config = w.directory / "init.lua"
    config.write_text(
        'rex.bind("ctrl+t", "client.mode.enter", {name="outer"})\n'
        'rex.bind("outer/i", "client.mode.enter", {name="inner"})\n'
        'rex.bind("outer/v", "pane.send_key", {key="o"})\n'
        'rex.bind("inner/v", "pane.send_key", {key="i"})\n'
        'rex.bind("inner/e", "client.mode.exit")\n'
        'rex.bind("inner/a", "client.mode.exit_all")\n'
        'rex.bind("ctrl+b>z", "client.key.forward")\n'
    )
    w.action("client.config.reload")
    time.sleep(0.15)
    w.key("Control_L", "Home")
    w.key("Control_L", "End")
    w.until(
        "Ctrl+Home and Ctrl+End reach the terminal",
        lambda: received.read_bytes().endswith(b"\x1b[1;5H\x1b[1;5F"),
    )
    base = len(received.read_bytes())
    for keys in [
        ("Control_L", "t"),
        ("v",),
        ("i",),
        ("v",),
        ("e",),
        ("v",),
        ("i",),
        ("a",),
        ("v",),
        ("Control_L", "b"),
        ("z",),
    ]:
        w.key(*keys)
    w.until(
        "nested mode enter/pop/clear and forwarded multi-key sequence",
        lambda: received.read_bytes()[base:] == b"oiovz",
    )
    w.passed(
        "client.mode.enter",
        "client.mode.exit",
        "client.mode.exit_all",
        "client.key.forward",
    )


def terminal_options(w):
    terminal_prefix = "client.setting.terminal."

    def set_value(suffix, value):
        w.action(terminal_prefix + suffix, value=value)

    def checked(*suffixes):
        w.passed(*(terminal_prefix + suffix for suffix in suffixes))

    def terminal_size():
        return w.api("com.superlogical.terminal.size", block_id=w.block(), args={})

    def dimensions():
        size = terminal_size()
        return size["columns"], size["rows"]

    base = settled_grid(w.window, w.display, terminal_size, w.until)
    prefs = w.directory / "rexorz/preferences.json"
    prefs.parent.mkdir(exist_ok=True)
    with ThreadPoolExecutor(max_workers=1) as caller:
        with prefs.with_suffix(".lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            reply = caller.submit(set_value, "typography.line_height", "40%")
            assert settled_grid(w.window, w.display, terminal_size, w.until) == base
            assert not reply.done()
        reply.result(timeout=8)
    w.until(
        "live row count decreases with increased line height",
        lambda: dimensions()[1] < base[1],
    )
    assert w.prefs()["options"][terminal_prefix + "typography.line_height"] == "40%"
    set_value("advanced_fonts.character_spacing", "3")
    w.until(
        "live column count decreases with increased character spacing",
        lambda: dimensions()[0] < base[0],
    )
    set_value("typography.line_height", "0")
    set_value("advanced_fonts.character_spacing", "0")
    w.until(
        "restoring cell geometry restores server PTY dimensions",
        lambda: dimensions() == base,
    )
    checked("typography.line_height", "advanced_fonts.character_spacing")

    received = raw_terminal(
        w,
        """
rows=['\\x1b[48;2;128;80;64m'+'X '*20+'\\x1b[0m',
      '\\x1b[38;2;115;60;168m'+'█'*40+'\\x1b[0m',
      '\\x1b[48;2;48;48;48m\\x1b[38;2;55;55;55m'+'█'*40+'\\x1b[0m',
      '\\x1b[1;3m'+'Sample bold italic fi ffi ==> αβγ Ω'*2+'\\x1b[0m',
      'Native selection sample here']
os.write(1,('\\x1b[2J\\x1b[3J\\x1b[H'+'\\r\\n'.join(rows)).encode())
""",
    )

    def visible(color):
        return bool(color_mask(w, color).getbbox())

    bg = (128, 80, 64)
    fg = (115, 60, 168)
    low = (55, 55, 55)
    w.until("drawn terminal truecolor", lambda: visible(bg) and visible(fg))
    set_value("colors.display_p3", True)
    w.until("P3 source converted to Linux framebuffer", lambda: not visible(bg))
    set_value("colors.display_p3", False)
    w.until("original sRGB color restored", lambda: visible(bg))
    set_value("colors.palette", True)
    w.until("foreground mapped to theme", lambda: not visible(fg) and visible(bg))
    set_value("colors.palette", False)
    w.until("extended RGB foreground restored", lambda: visible(fg) and visible(low))
    set_value("colors.contrast", True)
    w.until("low contrast run brightened", lambda: not visible(low))
    set_value("colors.contrast", False)
    checked("colors.display_p3", "colors.palette", "colors.contrast")

    set_value("selection.background", "#156c92")
    set_value("selection.foreground", "#fc9634")
    w.action("pane.select_all")
    w.until(
        "custom clipboard selection colors drawn",
        lambda: visible((21, 108, 146)) and visible((252, 150, 52)),
    )
    for keep_fg, keep_bg in [
        (True, False),
        (False, True),
        (True, True),
        (False, False),
    ]:
        set_value("selection.keep_cell_foreground", keep_fg)
        set_value("selection.keep_cell_background", keep_bg)
        w.until(
            f"selected cell colors foreground={keep_fg} background={keep_bg}",
            lambda keep_fg=keep_fg, keep_bg=keep_bg: visible(fg) == keep_fg
            and visible(bg) == keep_bg
            and visible((21, 108, 146)) != keep_bg
            and visible((252, 150, 52)) != keep_fg,
        )
    original = color_mask(w, (21, 108, 146)).tobytes()
    set_value("selection.corners", True)
    w.until(
        "selection cap corners rounded",
        lambda: color_mask(w, (21, 108, 146)).tobytes() != original,
    )
    checked("selection.background", "selection.foreground", "selection.corners")

    set_value("keyboard.option", "leftAlt")
    w.key("Alt_L", "b")
    w.key("Alt_R", "b")
    w.until(
        "left Alt as escape, right Alt as native Option character",
        lambda: received.read_bytes() == b"\x1bb" + "∫".encode(),
    )
    set_value("keyboard.option", "rightAlt")
    w.key("Alt_L", "b")
    w.key("Alt_R", "b")
    w.until(
        "right Alt as escape, left Alt as Option character",
        lambda: received.read_bytes().endswith("∫∫".encode() + b"\x1bb"),
    )
    checked("keyboard.option")

    def picture(rect):
        return w.screenshot().crop(rect).tobytes()

    def frame(rect):
        # The terminal worker and the X11 compositor are independently paced.
        last = picture(rect)
        for _ in range(20):
            time.sleep(0.04)
            now = picture(rect)
            if now == last:
                return now
            last = now
        return last

    # Use the captured terminal swatch itself as the coordinate reference.
    marker = w.until(
        "unselected terminal restored", lambda: color_mask(w, bg).getbbox()
    )
    x, y = marker[:2]
    height = marker[3] - marker[1]
    terminal_area = (x, y, x + 500, y + height * 8)
    w.action("client.setting.developer.mode.enabled", value=True)
    # A non-integral number of rows leaves a measurable remainder below the VT.
    w.window.configure(height=617)
    w.display.sync()
    time.sleep(0.15)
    start = color_mask(w, bg).getbbox()
    w.action("client.setting.developer.experimental.terminal_anchor", value="bottom")
    w.until(
        "terminal anchors below leftover row space",
        lambda: (b := color_mask(w, bg).getbbox()) and b[1] > start[1],
    )
    w.action("client.setting.developer.experimental.terminal_anchor", value="top")
    w.until("top anchor restored", lambda: color_mask(w, bg).getbbox() == start)
    w.passed("client.setting.developer.experimental.terminal_anchor")

    set_value("selection.play_animation_on_copy", True)
    w.action("pane.select_all")
    w.until("selected background", lambda: visible((21, 108, 146)))
    settled = frame(terminal_area)
    w.action("pane.copy")
    w.until("copy animates a selected run", lambda: picture(terminal_area) != settled)
    w.until(
        "copy shine fades to selected color", lambda: picture(terminal_area) == settled
    )
    checked("selection.play_animation_on_copy")
    w.key("q")
    w.until("selection cleared", lambda: visible(bg))

    fifo = (w.directory / "terminal-output").open("wb", buffering=0)

    def emit(text):
        fifo.write(text.encode())

    def family(name):
        from Xlib import X
        from prior_settings import settings_click, settings_words

        w.action("client.setting.terminal.typography.font")
        settings = w.until(
            "Terminal Font settings", lambda: w.titled_window("Rexorz Settings")
        )
        settings.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)
        w.display.sync()
        w.until(
            "font dialog visible",
            lambda: any(
                word == "terminal" and 250 < x < 410 and 105 < y < 190
                for word, x, y in settings_words(settings, w.display)
            ),
        )
        w.key("Home")
        labels = name.lower().split()
        previous = None

        def locate():
            nonlocal previous
            words = settings_words(settings, w.display)
            for word, x, y in words:
                if word == labels[0] and 250 < x < 490 and 165 < y < 520:
                    row = {
                        label
                        for label, right, close_y in words
                        if x < right < 540 and abs(y - close_y) < 6
                    }
                    if all(label in row for label in labels[1:]):
                        return x, y
            if words == previous:
                w.key("Home")
                previous = None
            else:
                previous = words
                for _ in range(3):
                    settings_click(w.display, 515, 430, button=5)

        selection = w.until("font listed in Settings: " + name, locate, seconds=30)
        settings_click(w.display, *selection)
        w.key("Return")
        w.until("font saved: " + name, lambda: w.prefs().get("font_family") == name)
        w.dismiss(settings)
        w.until(
            "terminal visible after font selection",
            lambda: not w.titled_window("Rexorz Settings"),
        )
        w.window.set_input_focus(X.RevertToParent, X.CurrentTime)
        w.display.sync()

    try:
        # Keep the cursor in blank space and exercise glyphs unsupported by the
        # base family but present with different outlines in both fallbacks.
        emit(
            "\x1b[1;1H\x1b[2J\x1b[?25l"
            + "☃☂☁" * 10
            + "\r\n\x1b[1;3m"
            + "Fi fixture ffi fi " * 4
            + "\x1b[0m"
        )
        family("Liberation Mono")
        set_value("advanced_fonts.fallback_fonts", ["Noto Sans Symbols 2", "Symbola"])
        first_fallback = frame(terminal_area)
        set_value("advanced_fonts.fallback_fonts", ["Symbola", "Noto Sans Symbols 2"])
        w.until(
            "changing fallback priority changes unavailable glyph outlines",
            lambda: picture(terminal_area) != first_fallback,
        )
        checked("advanced_fonts.fallback_fonts")

        family("Symbola")
        set_value("advanced_fonts.bold_italic", "both")
        set_value("advanced_fonts.synthesize", False)
        plain = frame(terminal_area)
        set_value("advanced_fonts.synthesize", True)
        w.until(
            "single-face family synthesizes missing bold italic",
            lambda: picture(terminal_area) != plain,
        )
        checked("advanced_fonts.synthesize")

        family("DejaVu Serif")
        emit("\x1b[1;1H\x1b[2J" + "ffi fi " * 8)
        set_value("advanced_fonts.ligatures", False)
        separate = frame(terminal_area)
        set_value("advanced_fonts.ligatures", True)
        w.until(
            "installed fi ligatures shape together",
            lambda: picture(terminal_area) != separate,
        )
        checked("advanced_fonts.ligatures")

        # Move the cursor across otherwise untouched cells. Only a trail can
        # paint the band between the old and new positions.
        emit("\x1b[2J\x1b[5;1H\x1b[?25h\x1b[2 q")
        time.sleep(0.3)
        marker_area = (x + 60, y + height * 2, x + 260, y + height * 7)
        steady = frame(marker_area)
        set_value("cursor.shaders", True)
        for effect in (
            "warp",
            "sweep",
            "comet",
            "blaze",
            "blazeTapered",
            "rainbow",
            "gradient",
            "frozen",
        ):
            set_value("cursor.shader", effect)
            emit("\x1b[5;52H")
            w.until(
                effect + " cursor trail appears", lambda: picture(marker_area) != steady
            )
            w.until(
                effect + " cursor trail fades", lambda: picture(marker_area) == steady
            )
            emit("\x1b[5;1H")
            time.sleep(0.3)
        # No-trail Blaze instead emits a short halo at the destination.
        set_value("cursor.shader", "blazeNoTrail")
        emit("\x1b[5;52H")
        time.sleep(0.35)
        end = frame(terminal_area)
        emit("\x1b[5;1H")
        time.sleep(0.3)
        emit("\x1b[5;52H")
        w.until(
            "stationary destination halo differs during animation",
            lambda: picture(terminal_area) != end,
        )
        w.until("destination settles", lambda: picture(terminal_area) == end)
        set_value("cursor.shaders", False)
        emit("\x1b[5;1H")
        for _ in range(6):
            assert picture(marker_area) == steady
            time.sleep(0.025)
        checked("cursor.shaders", "cursor.shader")
    finally:
        fifo.close()

    # Pause the private fixture server so only the local Ghostty preview can
    # reflow this live terminal. Resume it unconditionally after observation.
    import signal
    from pathlib import Path

    server_path = os.fsencode(str(w.directory / "server.sock"))
    private = None
    for command in Path("/proc").glob("[0-9]*/cmdline"):
        try:
            argv = command.read_bytes().split(b"\0")
        except OSError:
            continue
        if (
            argv[1:3] == [b"server", b"run"]
            and b"--listen" in argv
            and argv[argv.index(b"--listen") + 1] == server_path
        ):
            private = int(command.parent.name)
            break
    assert private is not None
    family("Liberation Mono")
    with (w.directory / "terminal-output").open("wb", buffering=0) as source:
        source.write(
            ("\x1b[2J\x1b[H\x1b[48;2;85;135;93m" + " " * 84 + "\x1b[0m").encode()
        )
    swatch = (85, 135, 93)
    baseline = w.until(
        "long colored terminal line", lambda: color_mask(w, swatch).getbbox()
    )
    old_height = baseline[3] - baseline[1]
    set_value("resizing.smooth", True)
    os.kill(private, signal.SIGSTOP)
    try:
        w.window.configure(width=400)
        w.display.sync()
        w.until(
            "speculative local reflow before server response",
            lambda: (b := color_mask(w, swatch).getbbox()) and b[3] - b[1] > old_height,
        )
    finally:
        os.kill(private, signal.SIGCONT)
    w.until(
        "server eventually accepts resized viewport", lambda: dimensions()[0] < base[0]
    )
    checked("resizing.smooth")
