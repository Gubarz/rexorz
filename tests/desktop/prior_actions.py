"""Behavioral coverage for the action IDs already registered before the full parity rollout."""

import json
import time
from pathlib import Path

from Xlib import X
from PIL import ImageGrab


class Workspace:
    def __init__(
        self,
        directory,
        rex,
        session,
        client,
        process,
        window,
        display,
        key,
        until,
        read_clipboard,
        dismiss,
        titled_window,
    ):
        self.directory = Path(directory)
        self.rex, self.session, self.client = rex, session, client
        self.process, self.window, self.display = process, window, display
        self.key, self.until, self.read_clipboard = key, until, read_clipboard
        self.dismiss, self.titled_window = dismiss, titled_window

    def action(self, name, **args):
        return self.rex(
            "-C",
            self.client,
            "do",
            "-s",
            self.session,
            name,
            "--args",
            json.dumps(args),
        )

    def api(self, method, **args):
        return json.loads(
            self.rex("api", "call", "-s", self.session, method, json.dumps(args))
        )

    def view(self):
        state = self.api("session.view")
        return next(
            w for w in state["windows"] if w["window_id"] == state["active_window_id"]
        )

    def block(self):
        return self.view()["focused_block_id"]

    def focus(self, block):
        self.api("session.focus_block", block_id=block)
        self.until("updated workspace focus", lambda: self.shown_block() == block)

    def shown_block(self):
        # Without a target the CLI selects its workspace session from this
        # client's presentation. The clipboard is an independent GUI observation.
        self.rex("-C", self.client, "do", "pane.copy_id")
        return self.read_clipboard(self.display)

    def prefs(self):
        path = self.directory / "rexorz/preferences.json"
        return json.loads(path.read_text()) if path.exists() else {}

    def text(self, value):
        for c in value:
            self.key("space" if c == " " else c)

    def replace(self, value):
        self.key("Control_L", "a")
        self.text(value)
        self.key("Return")

    def screenshot(self):
        return ImageGrab.grab(
            (0, 0, 930, 610), xdisplay=self.display.get_display_name()
        ).convert("RGB")

    def windows(self):
        pid_atom = self.display.intern_atom("_NET_WM_PID")
        result = []
        for w in self.display.screen().root.query_tree().children:
            prop = w.get_full_property(pid_atom, X.AnyPropertyType)
            if (
                prop
                and prop.value[0] == self.process.pid
                and w.get_attributes().map_state == X.IsViewable
            ):
                result.append(w)
        return result

    @staticmethod
    def passed(*actions):
        for action in actions:
            print(f"PASS action {action}", flush=True)


def cells(root):
    if root.get("block_id"):
        return {root["block_id"]: root["rect"]}
    split = root["split"]
    return {**cells(split["before"]), **cells(split["after"])}


def layout(w):
    from floating_controls import check_floating_controls
    from layout_frames import check_layout_frames
    from minimized_corner import check_minimized_corner

    check_layout_frames(w)
    check_floating_controls(w)

    def tiles():
        return cells(
            next(
                layer["layout"]
                for layer in w.view()["layers"]
                if layer["kind"] == "tiled"
            )
        )

    for action, direction in [
        ("pane.split", "right"),
        ("pane.split.left", "left"),
        ("pane.split.up", "up"),
        ("pane.split.down", "down"),
    ]:
        before = w.block()
        w.action(action, **({"direction": direction} if action == "pane.split" else {}))
        after = w.until(
            action, lambda before=before: w.block() if w.block() != before else None
        )
        positions = tiles()
        axis = 0 if direction in ("left", "right") else 1
        assert (positions[after][axis] < positions[before][axis]) == (
            direction in ("left", "up")
        )
        assert set(positions) == {before, after}
        w.passed(action)
        w.action("pane.close")
        w.until(
            "closed exactly one existing pane",
            lambda before=before: set(tiles()) == {before},
        )
        w.passed("pane.close")

    original = w.window.get_geometry()
    for width, height, split_axis in [(900, 360, 0), (450, 610, 1)]:
        before = w.block()
        w.window.configure(width=width, height=height)
        w.display.sync()

        def resized(before=before, split_axis=split_axis):
            size = w.api("com.superlogical.terminal.size", block_id=before, args={})
            aspect = size["columns"] / size["rows"]
            return aspect > 4 if split_axis == 0 else aspect < 2.5

        w.until("single terminal adapted to wide or tall window", resized)
        w.action("pane.split.auto")
        after = w.until(
            "best-fit split focused new pane",
            lambda before=before: w.block() if w.block() != before else None,
        )
        positions = tiles()
        assert set(positions) == {before, after}
        assert positions[after][split_axis] > positions[before][split_axis]
        assert positions[after][1 - split_axis] == positions[before][1 - split_axis]
        w.action("pane.close")
        w.until(
            "restored original pane after best-fit split",
            lambda before=before: set(tiles()) == {before},
        )
    w.window.configure(width=original.width, height=original.height)
    w.display.sync()
    w.passed("pane.split.auto")

    for horizontal in (True, False):
        lo, hi = ("left", "right") if horizontal else ("up", "down")
        axis = 0 if horizontal else 1
        a = w.block()
        w.action("pane.split." + hi)
        b = w.until(
            "split and focused", lambda a=a: w.block() if w.block() != a else None
        )
        for action, args, expect in [
            ("pane.focus." + lo, {}, a),
            ("pane.focus." + hi, {}, b),
            ("pane.focus", {"direction": lo}, a),
            ("pane.focus_next", {}, b),
            ("pane.focus_previous", {}, a),
        ]:
            w.action(action, **args)
            w.until(action, lambda expect=expect: w.block() == expect)
            w.passed(action)

        for action, args in [
            ("pane.move." + hi, {}),
            ("pane.move." + lo, {}),
            ("pane.move", {"direction": hi}),
        ]:
            before = tiles()
            w.action(action, **args)
            w.until(
                action,
                lambda a=a, b=b, before=before: tiles()[a] == before[b]
                and tiles()[b] == before[a],
            )
            w.passed(action)
        before = tiles()[b][axis + 2]
        w.action("pane.resize", direction=hi, amount=15)
        w.until(
            "divider moved by requested percentage",
            lambda axis=axis, b=b, before=before: abs(
                abs(tiles()[b][axis + 2] - before) - 0.15
            )
            < 0.011,
        )
        w.passed("pane.resize")
        w.action("pane.zoom")
        w.until(
            "zoomed existing block", lambda: w.view()["zoomed_block_id"] == w.block()
        )
        w.action("pane.zoom")
        w.until("unzoom", lambda: not w.view().get("zoomed_block_id"))
        w.passed("pane.zoom")
        w.action("pane.close")
        w.until("restored single tile", lambda: len(tiles()) == 1)

    base = w.block()

    def terminal_grid(block):
        size = w.api("com.superlogical.terminal.size", block_id=block, args={})
        return size["columns"], size["rows"]

    full_grid = w.until(
        "single pane has its full PTY width",
        lambda: grid if (grid := terminal_grid(base))[0] > 90 else None,
    )
    w.action("pane.split.right")
    second = w.until("second block", lambda: w.block() if w.block() != base else None)
    original_bounds = tiles()[second]
    original_grid = w.until(
        "split terminal geometry",
        lambda: size
        if abs((size := terminal_grid(second))[0] - full_grid[0] * original_bounds[2])
        <= 4
        else None,
    )
    w.action("pane.float")
    floating = w.until(
        "separate floating layer",
        lambda: next(
            (layer for layer in w.view()["layers"] if layer["kind"] == "floating"), None
        ),
    )
    assert floating["bounds"] == original_bounds, (floating["bounds"], original_bounds)
    time.sleep(0.22)
    assert terminal_grid(second) == original_grid
    assert w.block() == second
    w.action("pane.float")
    w.until(
        "dock existing block",
        lambda: len(w.view()["layers"]) == 1 and set(tiles()) == {base, second},
    )
    w.passed("pane.float")
    w.action("pane.new_floating")
    w.until(
        "new floating block",
        lambda: len(w.view()["layers"]) == 2 and w.block() not in {base, second},
    )
    w.passed("pane.new_floating")
    first_float = w.block()
    w.action("pane.minimize_floating")
    w.until("hidden layer", lambda: w.view()["layers"][-1].get("state") == "minimized")
    w.action("pane.minimize_floating")
    w.until(
        "restored layer", lambda: w.view()["layers"][-1].get("state") != "minimized"
    )
    w.passed("pane.minimize_floating")

    w.action("pane.new_floating")
    second_float = w.until(
        "second floating pane",
        lambda: block
        if (block := w.block()) not in {base, second, first_float}
        else None,
    )
    floats = {first_float, second_float}

    def floating_states():
        return {
            block["block_id"]: layer.get("state") == "minimized"
            for layer in w.view()["layers"]
            if layer["kind"] != "tiled"
            for block in layer["blocks"]
        }

    w.action("pane.minimize_all_floating")
    w.until(
        "both floating panes minimized",
        lambda: floating_states() == dict.fromkeys(floats, True),
    )
    assert w.block() in {base, second}
    w.action("pane.minimize_all_floating")
    w.until(
        "both original floating panes restored",
        lambda: floating_states() == dict.fromkeys(floats, False),
    )
    assert set(tiles()) == {base, second}
    w.passed("pane.minimize_all_floating")

    check_minimized_corner(w)
    check_floating_layer_actions(w)


def check_floating_layer_actions(w):
    from prior_settings import dialog_words

    def layers():
        return [layer["layer_id"] for layer in w.view()["layers"]]

    def pane_ids():
        return {
            block["block_id"]
            for layer in w.view()["layers"]
            for block in layer["blocks"]
        }

    before = pane_ids()
    order = layers()
    w.action("pane.new_floating")
    w.until("new floating layer", lambda: len(layers()) == len(order) + 1)
    target = layers()[-1]
    w.action("pane.split.right")
    w.until("split floating layer", lambda: len(pane_ids() - before) == 2)
    active = w.block()
    w.action("rexorz.layer.lower")
    w.until(
        "focused layer behind other floats",
        lambda: layers() == [order[0], target, *order[1:]],
    )
    assert w.block() == active
    w.passed("rexorz.layer.lower")

    w.action("client.setting.interface.confirm_close.panes", value=True)

    def prompt():
        return any(word == "layer?" for word, _, _ in dialog_words())

    def open_prompt():
        w.action("client.palette.toggle")
        w.text("close floating layer")
        w.key("Return")
        w.until("close layer confirmation", prompt)

    open_prompt()
    w.key("Escape")
    w.until("cancel leaves the layer open", lambda: not prompt())
    assert w.block() == active and len(pane_ids() - before) == 2
    open_prompt()
    w.key("Tab")
    w.key("Return")
    w.until(
        "closed both floating panes and preserved the other layers",
        lambda: pane_ids() == before and layers() == order,
    )
    w.passed("rexorz.layer.close")


def navigation(w):
    from Xlib.ext import xtest
    from prior_settings import settings_click, settings_words

    def active():
        return w.view()["window_id"]

    base = w.block()
    first = active()
    w.action("client.tab.new")
    second = w.until("second tab", lambda: active() if active() != first else None)
    b = w.block()
    for name, expected in (
        ("client.tab.previous", first),
        ("client.tab.next", second),
        ("client.tab.back", first),
        ("client.tab.recent", second),
        ("client.tab.back.in_session", first),
        ("client.tab.recent.in_session", second),
    ):
        w.action(name)
        w.until(name, lambda expected=expected: active() == expected)
        w.passed(name)

    w.action("pane.split.right")
    c = w.until("new split focus", lambda: w.block() if w.block() != b else None)
    for name in (
        "pane.focus_back",
        "pane.focus_recent",
        "pane.focus_back.in_session",
        "pane.focus_back.in_tab",
        "pane.focus_recent.in_tab",
    ):
        w.focus(b)
        w.focus(c)
        w.action(name)
        w.until(name, lambda: w.block() == b)
        w.passed(name)

    w.action("pane.zoom")
    w.until("entered zoom for navigation", lambda: w.view().get("zoomed_block_id") == b)
    w.action("client.navigate.back")
    w.until(
        "Back restored the split",
        lambda: not w.view().get("zoomed_block_id") and w.shown_block() == b,
    )
    w.action("client.navigate.forward")
    w.until("Forward restored zoom", lambda: w.view().get("zoomed_block_id") == b)
    w.action("pane.zoom")
    w.until(
        "restored split for other checks", lambda: not w.view().get("zoomed_block_id")
    )

    def sidebar_title(title):
        return any(
            word == title and x < 100 and y < 95
            for word, x, y in settings_words(w.window, w.display)
        )

    w.action("client.sidebar.activity.by_priority")
    w.until("Activity sidebar opened", lambda: sidebar_title("activity"))
    w.action("client.sidebar.activity.toggle")
    w.until("switched to Sessions sidebar", lambda: sidebar_title("sessions"))
    w.action("client.navigate.back")
    w.until("Back restored the Activity filter", lambda: sidebar_title("activity"))
    w.action("client.navigate.forward")
    w.until("Forward restored Sessions", lambda: sidebar_title("sessions"))
    w.action("client.sidebar.toggle")
    assert w.shown_block() == b

    for action, get_label in [
        (
            "pane.rename",
            lambda: next(
                r["label"]
                for layer in w.view()["layers"]
                for r in layer["blocks"]
                if r["block_id"] == w.block()
            ),
        ),
        ("client.tab.rename", lambda: w.view()["label"]),
        ("session.rename", lambda: w.api("session.view")["label"]),
    ]:
        w.action(action)
        w.replace("renamed")
        w.until(action, lambda get_label=get_label: get_label() == "renamed")
        w.passed(action)

    first_session = w.session
    other = json.loads(w.rex("new", "uniquesession", "--json"))["session_id"]
    other_view = json.loads(w.rex("api", "call", "-s", other, "session.view"))
    other_block = other_view["windows"][0]["focused_block_id"]
    first_block = w.block()

    def change(name, session, block, **args):
        w.action(name, **args)
        w.session = session
        w.until(name, lambda: w.shown_block() == block)
        w.passed(name)

    change("session.select", other, other_block, session_id=other)

    history_buttons = "client.setting.interface.window.show_history_buttons"
    w.action(history_buttons, value=True)
    time.sleep(0.3)
    xtest.fake_input(w.display, X.MotionNotify, x=80, y=25)
    xtest.fake_input(w.display, X.ButtonPress, 1)
    w.display.sync()
    try:
        w.until(
            "holding Back opens navigation history",
            lambda: any(
                label == "navigate"
                for label, x, y in settings_words(w.window, w.display)
                if x > 200 and y < 100
            ),
        )
    finally:
        xtest.fake_input(w.display, X.ButtonRelease, 1)
        w.display.sync()
    history_choice = w.until(
        "previous session rendered in the navigation history choices",
        lambda: next(
            (
                (x, y)
                for label, x, y in settings_words(w.window, w.display)
                if label == "renamed" and 235 < x < 695 and 82 < y < 235
            ),
            None,
        ),
    )
    settings_click(w.display, *history_choice)
    w.session = first_session
    w.until(
        "picked the previous session from history",
        lambda: w.shown_block() == first_block,
    )
    change("client.navigate.forward", other, other_block)
    w.action(history_buttons, value=False)
    change("client.navigate.back", first_session, first_block)
    change("client.navigate.forward", other, other_block)
    change("session.previous", first_session, first_block)
    change("session.next", other, other_block)
    change("session.back", first_session, first_block)
    change("session.recent", other, other_block)
    w.action("session.switch")
    w.text("renamed")
    w.key("Return")
    w.session = first_session
    w.until("session picked by name", lambda: w.shown_block() == first_block)
    w.passed("session.switch")
    w.api("session.focus_window", window_id=first)
    w.action("session.refresh")
    w.until("refreshed server active tab", lambda: w.shown_block() == base)
    w.passed("session.refresh")

    server = json.loads(w.rex("api", "call", "server.version"))
    if server["api_revision"] >= 23:
        w.action("pane.split.right")
        pane = w.until("undo fixture pane", lambda: w.block() != base and w.block())
        w.action("pane.close")
        w.until("closed undo fixture pane", lambda: w.block() == base)
        w.key("Super_L", "Shift_L", "t")
        w.until("Undo Close reopened the same pane", lambda: w.shown_block() == pane)
        w.passed("session.undo_close")

        remaining_pane = next(
            tab["focused_block_id"]
            for tab in w.api("session.view")["windows"]
            if tab["window_id"] == second
        )
        w.action("client.tab.move_to_session")
        w.text("uniquesession")
        w.key("Return")
        w.until(
            "tab moved while the remaining pane stays visible",
            lambda: active() == second and w.shown_block() == remaining_pane,
        )
        change("session.select", other, other_block, session_id=other)
        w.api("session.focus_window", window_id=first)
        w.until(
            "the moved pane can be opened in the destination",
            lambda: active() == first and w.shown_block() == pane,
        )
        w.passed("client.tab.move_to_session")


def check_prior(mode, *args):
    from lua_prompts import check_prompts
    from prior_settings import fullscreen, settings, ui
    from prior_terminal import terminal, terminal_options
    from server_actions import check_server_actions

    handlers = {
        "layout": layout,
        "navigation": navigation,
        "ui": ui,
        "settings": settings,
        "fullscreen": fullscreen,
        "terminal": terminal,
        "terminal-options": terminal_options,
        "lua-prompts": check_prompts,
        "server-actions": check_server_actions,
    }
    handlers[mode.removeprefix("--prior-")](Workspace(*args))
