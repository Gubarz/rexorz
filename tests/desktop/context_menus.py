"""Exercise workspace menus and session reordering with real pointer input."""

import io
import json
import subprocess
import time
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlsplit

from PIL import ImageGrab
from Xlib import X, XK
from Xlib.ext import xtest

from prior_settings import settings_click, settings_words, words
from tab_controls import tab_close_points


def check_context_menus(
    directory, rex, workspace, close_window, display, key, until, read_clipboard
):
    prefs = directory / "rexorz" / "preferences.json"
    prefs.parent.mkdir(exist_ok=True)
    prefs.write_text(
        json.dumps(
            {
                "toolbar_layout": "left",
                "sidebar_visible": True,
                "sidebar_width": 210,
                "options": {"client.setting.interface.animation.style": "off"},
            }
        )
    )

    def call(session, method, **args):
        return json.loads(rex("api", "call", "-s", session, method, json.dumps(args)))

    def new_session(name):
        return json.loads(rex("new", name, "--json", "--", "/bin/sh"))["session_id"]

    first = new_session("Jupiter")
    second = new_session("Neptune")
    call(first, "session.move", session_id=first, before_session_id=second)
    first_view = call(first, "session.view")["windows"][0]
    base_tab, left = first_view["window_id"], first_view["focused_block_id"]
    other_tab = call(second, "session.view")["windows"][0]["window_id"]
    call(first, "session.set_window_label", window_id=base_tab, label="Anchor")
    call(second, "session.set_window_label", window_id=other_tab, label="Satellite")
    layout = {"block": {"flavor": "com.superlogical.terminal.shell"}}
    call(second, "session.new_window", window_label="Orbit", layout=layout, focus=False)
    call(
        first,
        "session.new_split",
        anchor_id=left,
        direction="horizontal",
        side="after",
        layout=layout,
        focus=True,
    )

    def view():
        return call(first, "session.view")["windows"][0]

    right = view()["focused_block_id"]
    process, window = workspace("--session", first)

    def word(name, predicate=lambda x, y: True):
        return next(
            (
                (round(x), round(y))
                for text, x, y in settings_words(window, display)
                if text == name and predicate(x, y)
            ),
            None,
        )

    def sidebar_row(name):
        return until(
            f"{name} sidebar row",
            lambda: word(name, lambda x, y: 42 < x < 245)
            or next(
                (
                    (round(x), round(y))
                    for text, x, y in words((40, 62, 210, 414))
                    if text == name
                ),
                None,
            ),
        )

    def catalog():
        return {
            s["session_id"]: s["label"]
            for s in json.loads(rex("ls", "--json"))["sessions"]
        }

    def drag(from_point, to_point):
        for event, detail, position in [
            (X.MotionNotify, 0, from_point),
            (X.ButtonPress, 1, from_point),
            (X.MotionNotify, 0, (from_point[0], from_point[1] + 8)),
            (X.MotionNotify, 0, to_point),
            (X.ButtonRelease, 1, to_point),
        ]:
            xtest.fake_input(display, event, detail, x=position[0], y=position[1])
            display.sync()
            time.sleep(0.05)

    drag(sidebar_row("jupiter"), (104, 445))
    until(
        "first session moves past the last row",
        lambda: list(catalog()) == [second, first],
    )
    head = sidebar_row("neptune")
    drag(sidebar_row("jupiter"), (104, head[1] - 13))
    until(
        "session moves back above the first row",
        lambda: list(catalog()) == [first, second],
    )
    assert view()["focused_block_id"] == right

    def menu(point, name):
        settings_click(display, *point, button=3)
        return until(
            f"{name} context menu",
            lambda: word(
                "rename",
                lambda x, y: point[0] < x < point[0] + 165
                and point[1] < y < point[1] + 33,
            ),
        )

    clients = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
        "clients"
    ]
    client = next(
        c["client_id"] for c in clients if c["principal"].get("pid") == process.pid
    )
    instance = json.loads(rex("api", "call", "server.status", "{}"))["instance_id"]

    def shown_pane():
        rex("-C", client, "do", "pane.copy_id")
        return read_clipboard(display)

    def copy_link(label, kind, session_id, window_id=None):
        menu(sidebar_row(label), kind)
        key("Down")
        key("Down")
        key("Return")
        expected = {"instance_id": [instance]}
        if window_id is not None:
            expected["window_id"] = [window_id]

        def copied():
            value = read_clipboard(display)
            parts = urlsplit(value or "")
            return (
                parts.scheme == "rex"
                and parts.netloc == "session"
                and unquote(parts.path) == "/" + session_id
                and parse_qs(parts.query) == expected
                and value
            )

        return until(f"copy {kind} link for {label}", copied)

    current_link = copy_link("jupiter", "session", first)
    target_link = copy_link(
        "orbit",
        "tab",
        second,
        next(
            w["window_id"]
            for w in call(second, "session.view")["windows"]
            if w["label"] == "Orbit"
        ),
    )
    binary = Path(f"/proc/{process.pid}/exe").resolve(strict=True)
    subprocess.run([binary, target_link], check=True, timeout=5)
    until(
        "copied tab link opens the requested tab",
        lambda: call(second, "session.view")["active_window_id"]
        == parse_qs(urlsplit(target_link).query)["window_id"][0],
    )
    subprocess.run([binary, current_link], check=True, timeout=5)
    until(
        "copied session link returns to its focused pane", lambda: shown_pane() == right
    )
    print("PASS copied native session and tab links round-trip", flush=True)

    empty = json.loads(
        rex(
            "api",
            "call",
            "session.create",
            json.dumps({"label": "Vacant", "initial_windows": []}),
        )
    )["session_id"]
    until("empty background session appears", lambda: empty in catalog())
    menu(sidebar_row("vacant"), "session")
    key("Up")
    key("Return")
    until("empty session closes without confirmation", lambda: empty not in catalog())
    assert view()["window_id"] == base_tab and view()["focused_block_id"] == right

    print(
        "PASS: empty session closes without a prompt and preserves active selection",
        flush=True,
    )

    def rename(point, kind, value):
        settings_click(display, *menu(point, kind))
        until(
            f"{kind} rename sheet",
            lambda: word("rename", lambda x, y: x > 215 and y < 110),
        )
        for character in value:
            key(character)
        key("Return")

    rename(sidebar_row("neptune"), "session", "mercury")
    until(
        "the clicked inactive session is renamed",
        lambda: catalog()[second] == "mercury",
    )
    assert catalog()[first] == "Jupiter"
    rename(sidebar_row("satellite"), "tab", "comet")
    until(
        "the clicked inactive tab is renamed",
        lambda: call(second, "session.view")["windows"][0]["label"] == "comet",
    )
    assert view()["label"] == "Anchor" and view()["focused_block_id"] == right

    # Right-clicking an inactive shell should neither change the focused pane nor send input.
    rename((272, 180), "pane", "console")
    until(
        "the clicked inactive pane is renamed on the server",
        lambda: any(
            b["block_id"] == left and b["label"] == "console"
            for layer in view()["layers"]
            for b in layer["blocks"]
        ),
    )

    def text_in(bounds, mode):
        image = ImageGrab.grab(bounds, xdisplay=display.get_display_name())
        buf = io.BytesIO()
        image.resize((image.width * 3, image.height * 3)).save(buf, format="PNG")
        return (
            subprocess.check_output(
                ["tesseract", "stdin", "stdout", "--psm", mode],
                input=buf.getvalue(),
                stderr=subprocess.DEVNULL,
            )
            .decode()
            .lower()
        )

    until(
        "the clicked inactive pane gets a visible label",
        lambda: "console" in text_in((258, 5, 560, 35), "7"),
    )
    assert view()["focused_block_id"] == right
    menu((272, 180), "pane")
    key("Escape")
    assert view()["focused_block_id"] == right
    menu((272, 180), "pane")
    key("Up")
    key("Return")
    until(
        "Close Pane targets the clicked split",
        lambda: all(
            b["block_id"] != left for layer in view()["layers"] for b in layer["blocks"]
        ),
    )
    assert view()["focused_block_id"] == right

    menu(sidebar_row("comet"), "tab")
    key("Up")  # From no selection, Up reaches the last item.
    key("Return")
    until(
        "Close Tab targets the clicked background tab",
        lambda: all(
            w["window_id"] != other_tab
            for w in (call(second, "session.view")["windows"] or [])
        ),
    )

    def confirmation_visible():
        return "close this session" in text_in((251, 201, 671, 335), "6")

    def confirm_close():
        menu(sidebar_row("mercury"), "session")
        key("Up")
        key("Return")
        until("Close Session confirmation", confirmation_visible)

    confirm_close()
    key("Return")
    assert second in catalog()
    confirm_close()
    settings_click(display, 900, 500)
    until(
        "outside click dismisses the confirmation",
        lambda: not confirmation_visible(),
    )
    assert second in catalog()
    confirm_close()
    checkbox = until("session opt-out", lambda: word("again"))
    settings_click(display, *checkbox)
    key("Escape")
    assert second in catalog()
    confirm_close()
    key("Up")
    key("space")
    key("Up")
    key("Return")
    until(
        "confirmed close targets the inactive session",
        lambda: list(catalog()) == [first],
    )
    assert view()["window_id"] == base_tab and view()["focused_block_id"] == right

    until(
        "session opt-out saved",
        lambda: json.loads(prefs.read_text())["options"].get(
            "client.setting.interface.confirm_close.session"
        )
        is False,
    )
    extra = new_session("Venus")
    menu(sidebar_row("venus"), "session")
    key("Up")
    key("Return")
    until("session closes without asking again", lambda: extra not in catalog())
    assert first in catalog()

    rex("-C", client, "do", "-s", first, "client.tab_style.toggle")
    top_tab = until(
        "tab visible in the top toolbar", lambda: word("anchor", lambda x, y: y < 42)
    )
    rename(top_tab, "top tab", "harbor")
    until("top-toolbar tab can be renamed", lambda: view()["label"] == "harbor")

    def strip(name):
        def tab_label():
            for x, y in tab_close_points(window, display):
                for label, tx, ty in words((x - 77, y - 12, x - 12, y + 12), psm=7):
                    if label == name:
                        return round(tx), round(ty)

        return until(name + " appears in the tab strip", tab_label)

    def tab_list():
        return call(first, "session.view")["windows"]

    added = [
        call(first, "session.new_window", window_label=name, layout=layout, focus=False)
        for name in ("Beacon", "Grove", "Summit")
    ]
    beacon, grove, summit = (entry["window_id"] for entry in added)
    settings_click(display, *strip("beacon"))
    until(
        "first selected tab focused",
        lambda: call(first, "session.view")["active_window_id"] == beacon,
    )
    shift = display.keysym_to_keycode(XK.string_to_keysym("Shift_L"))
    point = strip("grove")
    xtest.fake_input(display, X.KeyPress, shift)
    settings_click(display, *point)
    xtest.fake_input(display, X.KeyRelease, shift)
    display.sync()
    key("Control_L", "Shift_L", "Next")
    until(
        "keyboard move reorders the selected range as a group",
        lambda: [tab["window_id"] for tab in tab_list()]
        == [base_tab, summit, beacon, grove],
    )
    point = strip("grove")
    settings_click(display, *point, button=3)
    until(
        "group tab menu opened",
        lambda: word(
            "mute",
            lambda x, y: point[0] <= x <= point[0] + 170
            and point[1] < y < point[1] + 35,
        ),
    )
    key("Down")
    key("Return")
    until(
        "selected tabs muted together",
        lambda: set(json.loads(prefs.read_text()).get("muted_tabs", []))
        == {beacon, grove},
    )
    key("Alt_L", "Super_L", "w")
    until(
        "keyboard close removes the entire selected range",
        lambda: [tab["window_id"] for tab in tab_list()] == [base_tab, summit],
    )

    settings_click(display, *strip("harbor"))
    until(
        "destination tab focused",
        lambda: call(first, "session.view")["active_window_id"] == base_tab,
    )
    menu(strip("summit"), "source tab")
    for _ in range(4):
        key("Down")
    key("Return")
    moved = added[-1]["block_ids"][0]
    until(
        "merge moves the live source pane into the current tab",
        lambda: len(tab_list()) == 1
        and any(
            pane["block_id"] == moved
            for layer in view()["layers"]
            for pane in layer["blocks"]
        ),
    )
    dragged = call(
        first, "session.new_window", window_label="delta", layout=layout, focus=False
    )["block_ids"][0]
    close_buttons = until(
        "source tab entered the tab strip",
        lambda: points
        if len(points := tab_close_points(window, display)) == 2
        else None,
    )
    close_x, close_y = close_buttons[-1]
    source = close_x - 35, close_y
    super_key = display.keysym_to_keycode(XK.string_to_keysym("Super_L"))
    xtest.fake_input(display, X.KeyPress, super_key)
    try:
        drag(source, (320, 270))
    finally:
        xtest.fake_input(display, X.KeyRelease, super_key)
        display.sync()
    until(
        "Super-drag merges the tab into the pane layout",
        lambda: len(tab_list()) == 1
        and any(
            pane["block_id"] == dragged
            for layer in view()["layers"]
            for pane in layer["blocks"]
        ),
    )
    print(
        "PASS group tab selection, reorder, mute, close, and live tab merge", flush=True
    )

    original_pane = shown_pane()
    assert original_pane == view()["focused_block_id"]
    outpost = new_session("Outpost")
    outpost_tab = call(outpost, "session.view")["active_window_id"]
    maple = call(
        first, "session.new_window", window_label="Maple", layout=layout, focus=False
    )["window_id"]

    def outpost_tabs():
        return {w["window_id"] for w in call(outpost, "session.view")["windows"]}

    menu(strip("maple"), "top tab")
    for _ in range(4):
        key("Down")
    key("Return")
    until(
        "Move Tab to Session picker",
        lambda: word("outpost", lambda x, _: x > 250),
    )
    key("Return")
    until("context menu moves the tab", lambda: maple in outpost_tabs())
    assert shown_pane() == original_pane
    assert call(outpost, "session.view")["active_window_id"] == outpost_tab

    rex("-C", client, "do", "-s", first, "client.tab_style.toggle")
    spruce = call(
        first, "session.new_window", window_label="Spruce", layout=layout, focus=False
    )["window_id"]

    drag(sidebar_row("spruce"), sidebar_row("outpost"))
    until(
        "drop on another session header moves the tab",
        lambda: spruce in outpost_tabs(),
    )
    assert shown_pane() == original_pane
    assert call(outpost, "session.view")["active_window_id"] == outpost_tab
    settings_click(display, *sidebar_row("spruce"))
    until(
        "clicked the transferred tab in the destination session",
        lambda: call(outpost, "session.view")["active_window_id"] == spruce,
    )
    drag(sidebar_row("harbor"), sidebar_row("spruce"))
    until(
        "drop from an inactive session onto a tab moves the whole tab",
        lambda: base_tab in outpost_tabs(),
    )
    assert not call(first, "session.view").get("windows")
    assert call(outpost, "session.view")["active_window_id"] == spruce
    print(
        "PASS context-menu and sidebar tab transfers preserve focus",
        flush=True,
    )
    close_window(process, window)
