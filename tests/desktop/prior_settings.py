"""Native settings, workspace chrome and host picker checks on a private display."""

import csv
import io
from itertools import groupby
import json
import os
import subprocess
import time

from PIL import ImageGrab, ImageOps
from Xlib import X, XK
from Xlib.ext import xtest


def sizes(w, block=None):
    reply = w.api(
        "com.superlogical.terminal.size", block_id=block or w.block(), args={}
    )
    return reply["columns"], reply["rows"]


def settings_words(window, display):
    window.configure(stack_mode=X.Above)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    time.sleep(0.22)
    shot = ImageGrab.grab((0, 0, 930, 720), xdisplay=display.get_display_name())
    buf = io.BytesIO()
    shot.resize((1860, 1440)).save(buf, format="PNG")
    data = subprocess.check_output(
        ["tesseract", "stdin", "stdout", "--psm", "11", "tsv"],
        input=buf.getvalue(),
        stderr=subprocess.DEVNULL,
    ).decode()
    return [
        (
            t["text"].lower().strip(),
            (int(t["left"]) + int(t["width"]) / 2) / 2,
            (int(t["top"]) + int(t["height"]) / 2) / 2,
        )
        for t in csv.DictReader(io.StringIO(data), delimiter="\t")
        if t["text"].strip()
    ]


def words(region, *, psm=6, cutoff=None):
    image = ImageGrab.grab(region, xdisplay=os.environ["DISPLAY"])
    image = ImageOps.grayscale(image)
    image = (
        ImageOps.autocontrast(ImageOps.invert(image))
        if cutoff is None
        else image.point(lambda value: 0 if value > cutoff else 255)
    )
    encoded = io.BytesIO()
    image.resize((image.width * 3, image.height * 3)).save(encoded, format="PNG")
    out = subprocess.check_output(
        ["tesseract", "stdin", "stdout", "--psm", str(psm), "tsv"],
        input=encoded.getvalue(),
        stderr=subprocess.DEVNULL,
    ).decode()
    return [
        (
            row["text"].casefold(),
            region[0] + (int(row["left"]) + int(row["width"]) / 2) / 3,
            region[1] + (int(row["top"]) + int(row["height"]) / 2) / 3,
        )
        for row in csv.DictReader(io.StringIO(out), delimiter="\t")
        if row["text"]
    ]


def dialog_words(*, cutoff=None):
    return words((240, 70, 690, 550), psm=11, cutoff=cutoff)


def dialog_button(label, message):
    # In dark mode a threshold between the focus ring and label colors keeps
    # OCR from merging the outlined button with its neighbor.
    labels = dialog_words(cutoff=140)
    if message not in " ".join(word for word, _, _ in labels):
        return None
    return next(((x, y) for word, x, y in reversed(labels) if word == label), None)


def settings_click(display, x, y, button=1):
    xtest.fake_input(display, X.MotionNotify, x=int(x), y=int(y))
    for kind in (X.ButtonPress, X.ButtonRelease):
        xtest.fake_input(display, kind, button)
    display.sync()


def settings_dialog_ok(window, display):
    geometry = window.get_geometry()
    x = min(geometry.width - 20, (geometry.width + 448) // 2) - 27
    start = geometry.height // 2
    strip = ImageGrab.grab(
        (x, start, x + 1, geometry.height - 20), xdisplay=display.get_display_name()
    ).convert("RGB")

    def accent(y):
        return strip.getpixel((0, y)) in ((36, 108, 191), (59, 138, 235))

    for colored, run in groupby(range(strip.height), key=accent):
        pixels = list(run)
        if colored and 22 <= len(pixels) <= 34:
            return x, start + (pixels[0] + pixels[-1]) // 2


def settings(w):
    w.action("client.settings")
    s = w.until("settings window", lambda: w.titled_window("Rexorz Settings"))
    w.passed("client.settings")
    s.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)
    s.set_input_focus(X.RevertToParent, X.CurrentTime)
    w.display.sync()

    def words():
        return settings_words(s, w.display)

    def click(x, y):
        settings_click(w.display, x, y)

    def choose(label):
        found = words()
        matches = [(x, y) for text, x, y in found if text == label and x > 180]
        assert matches, (label, [word for word, _, _ in found])
        click(*matches[0])

    def run(option, handler, key, expected):
        name = "client.setting." + option
        w.action(name)
        time.sleep(0.18)
        handler()
        w.until(option + " persisted", lambda: w.prefs().get(key) == expected)
        w.passed(name)

    appearance = w.until(
        "Appearance category in Settings",
        lambda: next(
            ((x, y) for text, x, y in words() if text == "appearance" and x < 180), None
        ),
    )
    click(*appearance)
    w.until(
        "color scheme on the Appearance page",
        lambda: any(text == "scheme" and x > 220 and y < 120 for text, x, y in words()),
    )
    assert not any(text == "themes" and x > 220 for text, x, y in words())

    def background():
        return max(
            ImageGrab.grab((910, 55, 911, 56), xdisplay=w.display.get_display_name())
            .convert("RGB")
            .getpixel((0, 0))
        )

    choose("light")
    w.until(
        "Appearance switches to the light color scheme",
        lambda: w.prefs().get("appearance") == "light" and background() > 180,
    )
    w.until(
        "only the active light palette is shown",
        lambda: any(text == "alpine" and x > 220 for text, x, _ in words()),
    )
    assert not any(
        text in ("palette", "abyssal") and x > 220 and y < 235 for text, x, y in words()
    )
    run("themes.light.palette", lambda: choose("alpine"), "light_theme", "alpine-milk")
    run("interface.appearance.scheme", lambda: choose("dark"), "appearance", "dark")
    w.until("Appearance switches to the dark color scheme", lambda: background() < 90)
    run(
        "themes.dark.palette", lambda: choose("abyssal"), "dark_theme", "abyssal-trench"
    )
    assert not any(text == "alpine" and x > 220 for text, x, y in words())
    choose("auto")
    w.until(
        "Appearance restores the system color scheme",
        lambda: w.prefs().get("appearance") == "auto",
    )

    def choose_toolbar_layout():
        positions = {
            text: (x, y)
            for text, x, y in words()
            if text in ("above", "below", "left", "right") and x > 245 and 110 < y < 230
        }
        ordered = [positions[label] for label in ("above", "below", "left", "right")]
        xs, ys = zip(*ordered, strict=True)
        assert list(xs) == sorted(xs) and max(ys) - min(ys) < 5, positions
        click(*positions["below"])

    run("interface.toolbar.layout", choose_toolbar_layout, "toolbar_layout", "bottom")
    assert not any(text == "scheme" and x > 220 for text, x, y in words())
    inactive = next((x, y) for text, x, y in words() if text == "inactive" and x > 220)
    middle = round(inactive[1])

    def inactive_switch():
        return ImageGrab.grab(
            (807, middle - 8, 842, middle + 8), xdisplay=w.display.get_display_name()
        ).tobytes()

    enabled_switch = inactive_switch()
    click(*inactive)
    w.until(
        "inactive pane buttons can be turned off",
        lambda: w.prefs().get("inactive_pane_buttons") is False,
    )
    w.until(
        "inactive pane switch repainted", lambda: inactive_switch() != enabled_switch
    )
    click(*inactive)
    w.until(
        "inactive pane buttons can be turned back on",
        lambda: w.prefs().get("inactive_pane_buttons") is True,
    )
    name = "client.setting.terminal.typography.font"
    w.action(name)
    time.sleep(0.3)
    families = words()
    default_y = next(
        y for text, x, y in families if text == "default" and 250 < x < 450
    )
    chosen = next(
        (
            t
            for t, x, y in families
            if 250 < x < 465
            and y > default_y + 50
            and t in ("cantarell", "carlito", "courier", "dejavu", "liberation", "noto")
        ),
        None,
    )
    assert chosen, families
    choose(chosen)
    w.key("Up")
    w.key("Return")
    family = w.until(
        "font choice confirms with Enter after a click and arrow key",
        lambda: w.prefs().get("font_family"),
    )
    assert not family.lower().startswith(chosen), family
    w.action(name)
    w.until(
        "Restore Default is visible", lambda: any(t == "restore" for t, _, _ in words())
    )
    w.key("Tab")
    w.key("Return")
    w.until(
        "keyboard reset moved the draft to the default",
        lambda: not any(t == "restore" for t, _, _ in words()),
    )
    assert w.prefs().get("font_family") == family
    w.key("Return")
    w.until(
        "Enter after Restore Default saves the font",
        lambda: w.prefs().get("font_family") is None,
    )
    w.passed(name)
    size = w.prefs().get("font_size", 12)

    def increment_unit(unit):
        # Anchor the stepper to its displayed value as the content column moves.
        values = words()
        matches = [
            (t, x, y)
            for t, x, y in values
            if x > s.get_geometry().width / 2 and t.endswith(unit)
        ]
        assert matches, values
        text, x_value, y_value = matches[0]
        plus = next(
            (
                x
                for label, x, y in values
                if label == "+" and x > x_value and abs(y - y_value) < 6
            ),
            None,
        )
        # Sparse-text OCR sometimes omits the + glyph. The button follows the
        # value, whose OCR center depends on whether the unit is a separate word.
        click(
            plus if plus is not None else x_value + (68 if text == unit else 78),
            y_value,
        )

    run("terminal.typography.size", lambda: increment_unit("pt"), "font_size", size + 1)
    run(
        "terminal.cursor.style",
        lambda: choose("underline"),
        "cursor_shape",
        "underline",
    )
    w.action("client.setting.terminal.cursor.force")
    w.until("force cursor shape toggled", lambda: w.prefs().get("force_cursor_shape"))
    w.passed("client.setting.terminal.cursor.force")
    run(
        "terminal.cursor.blink",
        lambda: choose("custom"),
        "cursor_blink",
        "custom",
    )
    ms = w.prefs().get("cursor_interval_ms", 500)
    run(
        "terminal.cursor.interval",
        lambda: increment_unit("ms"),
        "cursor_interval_ms",
        ms + 50,
    )
    shortcut_tab = w.until(
        "Shortcuts settings category",
        lambda: next(
            ((x, y) for text, x, y in words() if text == "shortcuts" and x < 180), None
        ),
    )
    click(*shortcut_tab)
    keybind = w.until(
        "Keybind Preset on Shortcuts",
        lambda: next(
            ((x, y) for text, x, y in words() if text == "keybind" and x > 180), None
        ),
    )
    click(*keybind)
    w.until(
        "Keybind Preset dropdown", lambda: any(text == "tmux" for text, _, _ in words())
    )
    assert w.prefs().get("keybind_preset", "default") == "default"

    click(110, 600)
    w.until(
        "click-away closed Keybind Preset",
        lambda: not any(text == "tmux" for text, _, _ in words()),
    )
    assert w.prefs().get("keybind_preset", "default") == "default"
    click(*keybind)
    choose("tmux")
    w.until(
        "confirmed keybind preset saved",
        lambda: w.prefs().get("keybind_preset") == "tmux",
    )

    icon = "client.setting.interface.app_icon.selection"
    general = w.until(
        "General settings category",
        lambda: next(
            ((x, y) for text, x, y in words() if text == "general" and x < 180), None
        ),
    )
    click(*general)
    fossil = w.until(
        "selected app icon in General",
        lambda: next(
            ((x, y) for text, x, y in words() if text == "fossil" and x > 600), None
        ),
    )
    click(*fossil)

    def icon_choices():
        ember = next(
            (
                (round(x), round(y))
                for text, x, y in words()
                if text == "ember" and x > 250
            ),
            None,
        )
        if ember is None:
            return None
        x, y = ember
        for row, matches_color in (
            (y - 34, lambda r, g, b: g > r + 25 and b > r + 15),
            (y, lambda r, g, b: r > g + 35 and r > b + 35 and r < 225),
            (y + 34, lambda r, g, b: b > g + 30 and b > r + 20),
        ):
            pixels = ImageGrab.grab(
                (x - 55, row - 12, x - 28, row + 12),
                xdisplay=w.display.get_display_name(),
            ).convert("RGB")
            if (
                sum(
                    count
                    for count, color in pixels.getcolors(648)
                    if matches_color(*color)
                )
                < 8
            ):
                return None
        return x, y + 34

    click(*w.until("artwork shown beside every App Icon choice", icon_choices))
    w.until(
        "Iris selection saved", lambda: w.prefs().get("options", {}).get(icon) == "iris"
    )
    w.passed(icon)


def check_pane_fonts(w, original):
    first = w.block()
    w.action("pane.split.right")
    second = w.until(
        "split focused", lambda: (b if (b := w.block()) != first else None)
    )

    def split_measured():
        left, right = sizes(w, first), sizes(w, second)
        if (
            left[0] < original[0]
            and abs(left[0] - right[0]) <= 1
            and left[1] == right[1]
        ):
            return left[1]

    def pane_rows():
        return sizes(w, first)[1], sizes(w, second)[1]

    rows = w.until("both split terminals measured", split_measured)
    w.action("client.font.increase")
    w.until("focused pane fits fewer rows", lambda: sizes(w, second)[1] < rows)
    enlarged = pane_rows()
    assert (
        enlarged[0] == rows
    ), f"Font change resized the sibling pane from {rows} to {enlarged[0]} rows"
    w.action("client.zoom.in")
    w.until(
        "zoom in affects both panes",
        lambda: all(a < b for a, b in zip(pane_rows(), enlarged, strict=True)),
    )
    w.action("client.zoom.reset")
    w.until("zoom reset preserves pane font", lambda: pane_rows() == enlarged)
    w.action("client.zoom.out")
    w.until(
        "zoom out affects both panes",
        lambda: all(a > b for a, b in zip(pane_rows(), enlarged, strict=True)),
    )
    w.action("client.zoom.reset")
    w.until("zoom reset restores both grids", lambda: pane_rows() == enlarged)
    w.action("client.font.reset")
    w.until("font reset restores matching grids", lambda: pane_rows() == (rows, rows))
    w.passed("client.zoom.in", "client.zoom.out", "client.zoom.reset")

    def ctrl_wheel(button):
        ctrl = w.display.keysym_to_keycode(XK.string_to_keysym("Control_L"))
        xtest.fake_input(w.display, X.KeyPress, ctrl)
        try:
            geometry = w.window.get_geometry()
            settings_click(w.display, geometry.width // 4, geometry.height // 2, button)
        finally:
            xtest.fake_input(w.display, X.KeyRelease, ctrl)
            w.display.sync()

    scroll = "client.setting.terminal.scrolling.ctrl_scroll_font"
    ctrl_wheel(4)
    w.until("Ctrl+Scroll enlarges the hovered pane", lambda: sizes(w, first)[1] < rows)
    assert sizes(w, second)[1] == rows
    w.action(scroll, value=False)
    ctrl_wheel(5)
    w.focus(first)
    assert sizes(w, first)[1] < rows, "Disabled Ctrl+Scroll still changed font size"
    w.action(scroll, value=True)
    ctrl_wheel(5)
    w.until("Ctrl+Scroll restores the pane", lambda: pane_rows() == (rows, rows))
    w.passed(scroll)
    w.focus(second)
    w.action("pane.close")
    w.until("original grid restored after split", lambda: sizes(w, first) == original)


def check_saved_hosts(w):
    middle = w.window.get_geometry().width // 2
    picker = (middle - 225, 48, middle + 225, 200)

    def catalog():
        hosts = json.loads(w.rex("hosts", "--json")).get("hosts") or []
        return {row["host"]["label"]: row["host"] for row in hosts}

    def enter_address(address):
        for char in address:
            if char == ":":
                w.key("Shift_L", "semicolon")
            else:
                w.key({"/": "slash", ".": "period"}.get(char, char))
        w.key("Return")

    def select_host(action, label):
        w.action(action)
        w.until(
            f"{label} listed for {action}",
            lambda: any(text == label for text, _, _ in words(picker, psm=11)),
        )
        w.text(label)
        w.key("Return")

    # A bare host triggers network discovery before the name prompt.
    w.action("client.host.add")
    enter_address("ssh://127.0.0.1:1")
    w.until(
        "host name prompt",
        lambda: any(text == "rename" for text, _, _ in words(picker, psm=11)),
    )
    w.replace("testhost")
    saved = w.until("host saved to private server", lambda: catalog().get("testhost"))
    assert saved["endpoints"] == ["ssh://127.0.0.1:1"]
    w.passed("client.host.add")

    select_host("client.host.edit", "testhost")
    w.replace("buildlab")
    w.key("Control_L", "a")
    enter_address("ssh://127.0.0.1:2")
    w.text("cloud")
    w.key("Return")
    edited = w.until("saved host renamed", lambda: catalog().get("buildlab"))
    assert edited["id"] == saved["id"]
    assert edited["endpoints"] == ["ssh://127.0.0.1:2"]
    assert edited["icon"] == "cloud"
    w.passed("client.host.edit")

    w.rex("hosts", "add", "--", "starbase", "ssh://127.0.0.1:3")
    first, second = catalog().values()
    order = [first["id"], second["id"]]
    select_host("client.host.move_up", second["label"])
    w.until("host moved up", lambda: w.prefs().get("host_order") == order[::-1])
    select_host("client.host.move_down", second["label"])
    w.until("host moved down", lambda: w.prefs().get("host_order") == order)
    w.passed("client.host.move_up", "client.host.move_down")

    select_host("client.host.remove", "buildlab")
    w.until("removed only the selected host", lambda: set(catalog()) == {"starbase"})
    w.passed("client.host.remove")


def ui(w):
    # REX_RUNTIME_DIR is the private server directory for both the client and
    # rex hosts, which resolves the personal server independently of --server.
    w.until("terminal viewport geometry settled", lambda: sizes(w)[0] != 80)
    time.sleep(0.25)
    original = sizes(w)
    w.action("client.font.increase")
    w.until(
        "larger font reduces terminal capacity",
        lambda: any(a < b for a, b in zip(sizes(w), original, strict=True)),
    )
    w.action("client.font.decrease")
    w.until("decreasing font restores grid", lambda: sizes(w) == original)
    w.action("client.font.increase")
    w.until(
        "increase reapplied",
        lambda: any(a < b for a, b in zip(sizes(w), original, strict=True)),
    )
    w.action("client.font.reset")
    w.until("reset restores grid", lambda: sizes(w) == original)
    w.passed("client.font.increase", "client.font.decrease", "client.font.reset")
    check_pane_fonts(w, original)
    first_tab = w.view()["window_id"]
    w.api("session.set_window_label", window_id=first_tab, label="Maple")
    w.action("client.tab.new")
    w.until(
        "second tab for sidebar navigation", lambda: w.view()["window_id"] != first_tab
    )
    second_tab = w.view()["window_id"]
    w.key("Super_L", "slash")
    w.until("opened sessions panel uses pane width", lambda: sizes(w)[0] < original[0])
    assert w.prefs().get("toolbar_layout", "top") == "top"

    def top_tab():
        return next(
            (
                (x, y)
                for word, x, y in settings_words(w.window, w.display)
                if word == "maple" and y < 42
            ),
            None,
        )

    settings_click(w.display, *w.until("top tab visible alongside sidebar", top_tab))
    w.until(
        "top tab selects original terminal with sidebar open",
        lambda: w.view()["window_id"] == first_tab,
    )

    def sidebar_heading(label):
        return any(
            word == label and x < 165 and 42 < y < 88
            for word, x, y in settings_words(w.window, w.display)
        )

    w.key("Super_L", "period")
    w.until("activity view is open", lambda: sidebar_heading("activity"))
    w.key("Super_L", "slash")
    w.until("closing activity restores pane width", lambda: sizes(w) == original)
    w.key("Super_L", "slash")
    w.until(
        "reopened panel preserves the Activity view",
        lambda: sidebar_heading("activity"),
    )
    w.key("Super_L", "period")
    w.until(
        "switching to Sessions keeps the panel open",
        lambda: sidebar_heading("sessions"),
    )
    w.key("Super_L", "slash")
    w.until(
        "closing the panel restores horizontal layout", lambda: sizes(w) == original
    )
    w.action("client.sidebar.toggle")
    w.until(
        "sessions panel visible before switching tab layout",
        lambda: w.prefs().get("sidebar_visible") and sizes(w)[0] < original[0],
    )
    w.action("client.tab_style.toggle")
    docked = w.until(
        "sidebar layout consumes columns",
        lambda: (
            cols
            if w.prefs().get("toolbar_layout") == "left"
            and (cols := sizes(w)[0]) < original[0]
            else None
        ),
    )
    w.passed("client.tab_style.toggle")
    w.action("client.sidebar.toggle")
    w.until(
        "hidden sidebar returns columns",
        lambda: w.prefs().get("sidebar_visible") is False
        and docked < sizes(w)[0] < original[0],
    )
    w.passed("client.sidebar.toggle")
    w.key("Super_L", "Shift_L", "s")
    w.until(
        "toolbar shortcut restores top tabs from hidden left layout",
        lambda: w.prefs().get("toolbar_layout") == "top" and top_tab(),
    )
    w.api("session.close_window", window_id=second_tab)
    w.action("client.theme.change", theme="alpine-milk")
    w.until(
        "explicit theme selected", lambda: w.prefs().get("light_theme") == "alpine-milk"
    )
    w.passed("client.theme.change")

    first = w.block()
    w.action("pane.split.right")
    w.until("split focused", lambda: w.block() != first)
    w.action("client.close")
    w.until(
        "contextual close removed the active pane",
        lambda: w.block() == first and len(w.view()["layers"][0]["blocks"]) == 1,
    )
    prev = w.view()["window_id"]
    w.action("client.palette.toggle")
    w.text("new tab")
    middle = w.window.get_geometry().width // 2
    shortcut_y = w.until(
        "New Tab shortcut appears on the right in command search",
        lambda: next(
            (
                y
                for text, x, y in settings_words(w.window, w.display)
                if x > middle and text == "super+t"
            ),
            None,
        ),
    )
    settings_click(w.display, middle, shortcut_y)
    w.until("palette created tab", lambda: w.view()["window_id"] != prev)
    w.passed("client.palette.toggle")

    def clients():
        rows = json.loads(w.rex("api", "call", "client.list", '{"kinds":["app"]}'))[
            "clients"
        ]
        return {
            r["client_id"] for r in rows if r["principal"].get("pid") == w.process.pid
        }

    previous = clients()
    w.action("client.window.new")
    new = w.until(
        "registered workspace window", lambda: next(iter(clients() - previous), None)
    )
    w.until("second native window", lambda: len(w.windows()) == 2)
    w.passed("client.window.new")
    w.rex("-C", new, "do", "-s", w.session, "client.window.close")
    w.until(
        "closed only new workspace",
        lambda: clients() == previous and len(w.windows()) == 1,
    )
    w.passed("client.window.close")
    w.window.set_input_focus(X.RevertToParent, X.CurrentTime)
    w.display.sync()

    check_saved_hosts(w)
    w.action("client.host.switch")
    w.text("local")
    w.key("Return")
    assert len(clients()) == 1 and len(w.windows()) == 1
    w.passed("client.host.switch")
    w.action("client.host.open_in_new_window", local=True)
    w.until(
        "explicit command opens a second local window",
        lambda: len(clients()) == 2 and len(w.windows()) == 2,
    )

    # With a single pane in the selected tab, Close should leave the other
    # tab and both native windows available.
    before_close = clients()
    closed_tab = w.view()["window_id"]
    assert closed_tab != prev and len(w.view()["layers"][0]["blocks"]) == 1
    w.action("client.close")
    w.until(
        "contextual close leaves the sibling tab",
        lambda: [tab["window_id"] for tab in w.api("session.view")["windows"]]
        == [prev],
    )
    assert w.block() == first and clients() == before_close

    # Moving this workspace's only visible tab out leaves an empty native
    # window. Close there must preserve the detached tab and its original PTY.
    w.action("client.tab.move_to_new_window")
    detached = w.until(
        "last tab moved into its own window",
        lambda: next(iter(clients() - before_close), None),
    )
    w.action("client.close")
    w.until(
        "contextual close removed only the empty native window",
        lambda: clients() == (before_close - {w.client}) | {detached}
        and len(w.windows()) == 2,
    )
    assert w.view()["window_id"] == prev and w.block() == first
    w.rex("-C", detached, "do", "-s", w.session, "pane.copy_id")
    assert w.read_clipboard(w.display) == first
    w.passed("client.close")


def fullscreen(w):
    state = w.display.intern_atom("_NET_WM_STATE")
    fullscreen = w.display.intern_atom("_NET_WM_STATE_FULLSCREEN")

    def full():
        value = w.window.get_full_property(state, X.AnyPropertyType)
        return bool(value and fullscreen in value.value)

    w.action("client.window.fullscreen.toggle")
    w.until(
        "fullscreen property and dimensions applied by WM",
        lambda: full()
        and w.window.get_geometry().width == w.display.screen().width_in_pixels,
    )
    w.action("client.window.fullscreen.toggle")
    w.until("fullscreen property removed by WM", lambda: not full())
    w.passed("client.window.fullscreen.toggle")
