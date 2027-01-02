"""Check native terminal and workspace rendering on the private X11 display."""

import base64
import json
import os
import shlex
import time
from PIL import ImageChops, ImageGrab


def check_prompt_border(fd, grab, until):
    """Exercise the solid lines and half blocks used by OpenCode's input box."""
    blue = (92, 156, 245)
    gray = (72, 73, 74)
    reference = (126, 25, 158)
    line = "\x1b[38;2;92;156;245m"
    background = "\x1b[48;2;72;73;74m"
    rows = "".join(
        f"\x1b[{row};4H{line}┃{background}{' ' * 30}\x1b[0m" for row in range(3, 7)
    )
    sample = (
        "\x1b[2J\x1b[?25l\x1b[3;1H\x1b[48;2;126;25;158m \x1b[0m"
        + rows
        + f"\x1b[7;4H{line}╹\x1b[38;2;72;73;74m{'▀' * 30}\x1b[0m\r\n"
    )
    os.write(fd, sample.encode())

    def ready():
        image = grab((0, 42, 425, 300))
        pixels = image.load()
        corners = [
            (x, y)
            for y in range(image.height)
            for x in range(64)
            if pixels[x, y] == reference
        ]
        return (
            (image, corners)
            if corners and any(rgb == gray for _, rgb in image.getcolors(65536))
            else None
        )

    image, marker = until("solid prompt border fixture visible", ready)
    x, y = min(x for x, _ in marker), min(y for _, y in marker)
    width = max(px for px, _ in marker) - x + 1
    height = max(py for _, py in marker) - y + 1
    pixels = image.load()
    rule = x + 3 * width + width // 2
    left = x + 4 * width
    bottom = y + 4 * height + height // 2
    gaps = sum(pixels[rule, py] != blue for py in range(y, bottom))
    stripes = sum(
        pixels[px, py] != gray
        for py in range(y + 4 * height, bottom)
        for px in range(left, left + 30 * width)
    )
    assert not (
        gaps or stripes
    ), f"OpenCode borders have {gaps} missing line pixels and {stripes} missing fill pixels"
    assert pixels[rule, bottom] != blue and pixels[left, bottom] != gray

    symbols = "➜○⌘⌥⌃"
    text = "\x1b[2J" + "".join(
        f"\x1b[{row};1H\x1b[48;2;126;25;158m{glyph}   \x1b[0m"
        for row, glyph in enumerate(symbols, start=3)
    )
    os.write(fd, (text + "\r\n").encode())

    def symbols_visible():
        image = grab((0, 42, 425, 300))
        samples = [
            image.crop((x, y + row * height, x + 2 * width, y + (row + 1) * height))
            for row in range(len(symbols))
        ]
        flat = tuple((channel, channel) for channel in reference)
        return all(
            sample.getpixel((2 * width - 1, 0)) == reference
            and sample.getextrema() != flat
            for sample in samples
        ) and len({sample.tobytes() for sample in samples}) == len(symbols)

    until("five distinct terminal and modifier glyphs", symbols_visible)


def check_render_options(
    root, rex, perform, session, view, x, key, until, read_clipboard
):
    interface = "client.setting.interface."
    terminal = "client.setting.terminal."
    chrome = (0, 0, 930, 42)
    entire = (0, 0, 930, 610)
    area = (15, 87, 425, 300)
    issues = []

    def grab(box):
        return ImageGrab.grab(box, xdisplay=os.environ["DISPLAY"]).convert("RGB")

    def before(box):
        # Let GPUI complete any in-progress layout/animation before taking a baseline.
        prev = grab(box)
        for _ in range(15):
            time.sleep(0.06)
            now = grab(box)
            if now.tobytes() == prev.tobytes():
                return now
            prev = now
        return prev

    def different(old, box):
        diff = ImageChops.difference(old, grab(box))
        return (
            diff.getbbox() is not None
            and sum(
                count
                for count, rgb in diff.getcolors(diff.width * diff.height)
                if max(rgb) >= 6
            )
            > 15
        )

    def options(id, a, b, box):
        perform(id, value=a)
        old = before(box)
        perform(id, value=b)
        try:
            until(id, lambda: different(old, box))
        except AssertionError:
            issues.append(id + " has no observable pixel effect")
        perform(id, value=a)

    def set_(kind, id, value):
        perform(kind + id, value=value)

    first = view()["focused_block_id"]
    perform("pane.split.right")
    until("second pane", lambda: view()["focused_block_id"] != first)
    second = view()["focused_block_id"]

    # Set a stable set of terminal cells through independent live PTY streams.
    fds = []
    try:
        for i, block in enumerate([first, second]):
            fifo = root / f"render-{i}"
            os.mkfifo(fifo)
            fd = os.open(fifo, os.O_RDWR | os.O_NONBLOCK)
            fds.append(fd)
            ready = root / f"render-ready-{i}"
            if i == 0:
                process = "bash --noprofile --norc -c " + shlex.quote(
                    "while IFS= read -r line; do printf '%s\\n' \"$line\"; done"
                )
            else:
                process = "python3 -u -c " + shlex.quote(
                    "import os\nwhile chunk := os.read(0, 8192): os.write(1, chunk)"
                )
            rex(
                "send",
                "-s",
                session,
                "-b",
                block,
                f"stty -echo; touch {shlex.quote(str(ready))}; exec {process} < {shlex.quote(str(fifo))}\n",
            )
            until("stable test terminal", ready.exists)
        set_(interface, "active_panes.fade", "off")
        check_prompt_border(fds[0], grab, until)
        sample = (
            "\x1b[2J\x1b[3;1H\x1b[?25l"
            "\x1b[48;2;80;107;146m\x1b[38;2;84;111;149m"
            + "MMi>=fi   "
            * 3
            + "\x1b[0m\r\n"
            "\x1b[1mBold test iiiii WWWWW 012345\x1b[0m\r\n"
            "\x1b[3mItalic test iiiii WWWWW 012345\x1b[0m\r\n"
            "ASCII italics 0123456789\r\n"
            "全角字 漢字 Ελληνικά ➽\r\n"
        )
        for fd in fds:
            os.write(fd, sample.encode())

        def capture(block):
            return rex("capture", "--trim", "-s", session, "-b", block)

        for block in (first, second):
            until(
                "marker text in server PTY",
                lambda block=block: "MMi>=fi" in capture(block),
            )

        marker = (80, 107, 146)

        def has_marker():
            screenshot = grab(area)
            return any(
                n > 30 and val == marker
                for n, val in screenshot.getcolors(screenshot.width * screenshot.height)
            )

        def marker_rows():
            image = grab(area)
            return [
                y + area[1]
                for y in range(image.height)
                if any(image.getpixel((x, y)) == marker for x in range(65))
            ]

        try:
            until("truecolor terminal marker", has_marker)
        except AssertionError as error:
            screenshot = grab(entire)
            palette = screenshot.getcolors(screenshot.width * screenshot.height)
            raise AssertionError(
                f"{error}; most frequent colors: {sorted(palette, reverse=True)[:10]}; "
                f"marker across window: {[pair for pair in palette if pair[1] == marker]}; "
                f"left PTY: {capture(first)[-350:]!r}"
            ) from error

        original_rows = marker_rows()
        assert original_rows, "initial text row missing"
        for id, a, b in (
            ("colors.display_p3", False, True),
            ("colors.contrast", False, True),
            ("colors.palette", False, True),
            ("typography.line_height", 0, 8),
            ("advanced_fonts.character_spacing", "0", "3"),
            ("advanced_fonts.smoothing", True, False),
            ("advanced_fonts.bold_italic", "both", "neither"),
            ("typography.style", "Regular", "Bold"),
        ):
            options(terminal + id, a, b, area)
            if id == "advanced_fonts.character_spacing":
                until(
                    "restored column width preserves the text row",
                    lambda: marker_rows() == original_rows,
                )

        # A real drag must fill the X clipboard on release only if enabled.
        from Xlib import X
        from Xlib.ext import xtest

        perform("pane.focus.left")
        until("left renderer selected", lambda: view()["focused_block_id"] == first)
        perform("pane.copy_id")
        assert read_clipboard(x) == first
        stripe = marker_rows()
        assert stripe, "stable text row missing"
        row = stripe[len(stripe) // 2]
        selection_box = (15, min(stripe), 180, max(stripe) + 1)

        def select():
            for kind, args in [
                (X.MotionNotify, dict(x=25, y=row)),
                (X.ButtonPress, dict(detail=1)),
                (X.MotionNotify, dict(x=137, y=row)),
                (X.ButtonRelease, dict(detail=1)),
            ]:
                xtest.fake_input(x, kind, **args)
                x.sync()

        set_(terminal, "selection.copy_on_select", False)
        select()
        assert read_clipboard(x) == first
        set_(terminal, "selection.copy_on_select", True)
        select()
        until(
            "drag copied actual text",
            lambda: "MMi" in read_clipboard(x) or ">=fi" in read_clipboard(x),
        )
        options(terminal + "selection.foreground", "#cc5a91", "#29443d", selection_box)
        options(terminal + "selection.background", "#31ac71", "#d36928", selection_box)

        # The 3px corners should reveal the program color under the selection.
        set_(terminal, "selection.corners", False)
        square = before(selection_box)
        green = (49, 172, 113)
        edge = [x for x in range(square.width) if square.getpixel((x, 0)) == green]
        assert edge, "missing square selection"

        def rounded_selection():
            image = grab(selection_box)
            return all(
                image.getpixel((edge[0], y)) == image.getpixel((edge[-1], y)) == marker
                and image.getpixel((edge[len(edge) // 2], y)) == green
                for y in (0, image.height - 1)
            )

        set_(terminal, "selection.corners", True)
        until("rounded selection over the terminal marker", rounded_selection)
        set_(terminal, "selection.corners", False)
        perform("pane.focus.right")
        until("right renderer selected", lambda: view()["focused_block_id"] == second)
        os.write(fds[1], b"\x1b]2;QA Explicit title\x07")
        until(
            "reported OSC title",
            lambda: "QA Explicit title"
            in rex(
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.terminal.title",
                '{"block_id":"' + second + '","args":{}}',
            ),
        )
        options(terminal + "titles.prefer_generated", False, True, (0, 42, 930, 86))

        # The first chord of a two-key binding paints a hint while waiting for its continuation.
        (root / "init.lua").write_text('rex.bind("ctrl+t>y","session.refresh")\n')
        perform("client.config.reload")
        set_(terminal, "keyboard.sequence_hints", False)
        hint_box = (530, 490, 930, 610)
        hidden = before(hint_box)
        key("Control_L", "t")
        assert not different(hidden, hint_box)
        key("Escape")
        set_(terminal, "keyboard.sequence_hints", True)
        hidden = before(hint_box)
        key("Control_L", "t")
        until("visible key sequence hint", lambda: different(hidden, hint_box))
        key("Escape")

        for id, a, b in (
            ("appearance.style", "glass", "classic"),
            ("appearance.tint", True, False),
            ("tabs.count", 3, 0),
            ("tabs.color", "always", "never"),
            ("tabs.shell_icon_theme", "default", "accent"),
            ("tab_behavior.fill", False, True),
        ):
            options(interface + id, a, b, chrome)
        for id, a, b in (
            ("appearance.glass", False, True),
            ("panes.density", "comfortable", "compact"),
            ("active_panes.fade", "off", "both"),
            ("active_panes.active_border", False, True),
        ):
            options(interface + id, a, b, entire)
        set_(interface, "active_panes.active_border", True)
        options(interface + "active_panes.active_border_color", "red", "green", entire)
        options(interface + "active_panes.active_border_opacity", 100, 15, entire)

        # Fading an inactive window also affects the selected pane.
        set_(interface, "active_panes.fade", "both")
        window = x.get_input_focus().focus
        focused_chrome = before(chrome)
        x.screen().root.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()
        until("inactive toolbar dims", lambda: different(focused_chrome, chrome))
        options(
            interface + "active_panes.inactive_window", False, True, (470, 87, 890, 290)
        )
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()
        until(
            "toolbar contrast restored", lambda: not different(focused_chrome, chrome)
        )
        set_(interface, "active_panes.fade", "off")

        # Two identical opaque patches should look the same even when one covers an old tile.
        top = (24, 211, 156)
        tiles = b"\x1b[2J"
        for column, image_id, color in (
            (1, 1, (239, 45, 79)),
            (1, 2, top),
            (12, 3, top),
        ):
            tiles += f"\x1b[3;{column}H\x1b_Ga=T,f=24,i={image_id},s=16,v=16,c=7,r=3,C=1,q=2;".encode()
            tiles += base64.b64encode(bytes(color) * (16 * 16)) + b"\x1b\\"
        os.write(fds[1], tiles)
        browser_area = (470, 87, 890, 290)

        def patch_centers():
            image = grab(browser_area)
            for y in range(image.height):
                xs = [x for x in range(image.width) if image.getpixel((x, y)) == top]
                if xs and xs[-1] - xs[0] > len(xs) + 10:
                    return (xs[0] + 8, y + 8), (xs[-1] - 8, y + 8)

        overlap, plain = until("both Kitty patches are visible", patch_centers)
        set_(interface, "active_panes.fade", "both")
        perform("pane.focus.left")
        until(
            "the browser's sibling has focus",
            lambda: view()["focused_block_id"] == first,
        )
        until(
            "inactive Kitty patches are dimmed",
            lambda: grab(browser_area).getpixel(plain) != top,
        )
        faded = before(browser_area)
        assert faded.getpixel(overlap) == faded.getpixel(
            plain
        ), "inactive Kitty graphics show the covered tile"
        perform("pane.focus.right")
        until(
            "both Kitty patches return to full color",
            lambda: patch_centers() == (overlap, plain),
        )
        os.write(fds[1], b"\x1b_Ga=d,d=A,q=2\x1b\\")
        set_(interface, "active_panes.fade", "off")

        # Full-screen application backgrounds can fill the surrounding pane and optionally the header.
        for fd in fds:
            os.write(fd, b"\x1b[?1049h\x1b[48;2;201;72;115m\x1b[2J\x1b[H\x1b[?25l\n")
        options(interface + "pane_padding.color", "off", "always", entire)
        set_(interface, "pane_padding.color", "always")
        program_bg = (201, 72, 115)

        def transparent_seams():
            screen = grab(entire).load()
            return all(screen[px, 300] == program_bg for px in range(12, 456)) and all(
                screen[200, py] == program_bg for py in range(90, 599)
            )

        until(
            "program fill reaches through right and bottom partial cells",
            transparent_seams,
        )
        set_(interface, "pane_padding.color", "automatic")
        until(
            "automatic fill keeps alternate-screen edges continuous", transparent_seams
        )
        set_(interface, "pane_padding.color", "always")
        options(interface + "pane_padding.program_background", False, True, entire)

        dimensions = json.loads(
            rex(
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.terminal.size",
                json.dumps({"block_id": first, "args": {}}),
            )
        )
        middle_row = (dimensions["rows"] - 1) // 2 + 1
        accent = (179, 95, 41)
        os.write(
            fds[0], f"\x1b[{middle_row};1H\x1b[48;2;179;95;41m\x1b[2K\x1b[H\n".encode()
        )

        def mixed_edge_is_clean():
            screen = grab(entire).load()
            # Sample the straight sides, outside the corner antialiasing.
            rows = range(90, 590)
            return any(screen[40, y] == accent for y in rows) and all(
                screen[12, y] == screen[40, y] == screen[455, y] for y in rows
            )

        until(
            "both margins follow the highlighted row without tinting adjacent rows",
            mixed_edge_is_clean,
        )

        # Scrolling a colored line into the header must not retint the inactive pane.
        set_(interface, "pane_padding.program_background", True)
        set_(interface, "active_panes.fade", "both")
        os.write(fds[0], b"\x1b[2;1H\x1b[48;2;22;156;219m\x1b[2K\x1b[H\n")

        def second_row_colored():
            pixels = grab(entire).load()
            return pixels[240, 105] != pixels[240, 90]

        until("colored row below the top", second_row_colored)
        initial = before(entire)
        os.write(fds[0], b"\x1b[1S\x1b[H\n")
        until(
            "program header follows the new first row",
            lambda: grab(entire).getpixel((240, 60)) != initial.getpixel((240, 60)),
        )
        assert before(entire).getpixel((240, 240)) == initial.getpixel(
            (240, 240)
        ), "the top row changed the tint of unrelated rows in the inactive pane"
    finally:
        for fd in fds:
            os.close(fd)
    assert not issues, "; ".join(issues)
