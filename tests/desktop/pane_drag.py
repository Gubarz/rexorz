"""Exercise tiled-pane dragging through X11 and verify the server layout and live shells."""

import json
import re
import time

from Xlib import X, XK
from Xlib.ext import xtest

from prior_actions import cells
from prior_settings import settings_words


def check_pane_drag(
    rex,
    session,
    view,
    display,
    workspace,
    close_window,
    paint,
    painted,
    until,
    state,
    dismiss_window,
    windows,
):
    def layout():
        return next(
            layer["layout"] for layer in view()["layers"] if layer["kind"] == "tiled"
        )

    def positions():
        return cells(layout())

    def pointer(point):
        xtest.fake_input(display, X.MotionNotify, x=point[0], y=point[1])
        display.sync()

    def click(point, typed=""):
        pointer(point)
        xtest.fake_input(display, X.ButtonPress, 1)
        xtest.fake_input(display, X.ButtonRelease, 1)
        for char in typed:
            keycode = display.keysym_to_keycode(XK.string_to_keysym(char))
            xtest.fake_input(display, X.KeyPress, keycode)
            xtest.fake_input(display, X.KeyRelease, keycode)
        display.sync()

    def drag(start, end, cancel=False):
        pointer(start)
        xtest.fake_input(display, X.ButtonPress, 1)
        display.sync()
        for i in range(1, 19):
            pointer(
                tuple(
                    round(a + (b - a) * i / 18) for a, b in zip(start, end, strict=True)
                )
            )
            time.sleep(0.016)
        if cancel:
            escape = display.keysym_to_keycode(XK.string_to_keysym("Escape"))
            xtest.fake_input(display, X.KeyPress, escape)
            xtest.fake_input(display, X.KeyRelease, escape)
            display.sync()
        xtest.fake_input(display, X.ButtonRelease, 1)
        display.sync()

    def shell_line(block, command):
        rex("send", "-s", session, "-b", block, command + "\n")

    def output(block):
        return rex("capture", "-s", session, "-b", block, "--trim", "--unwrap")

    first = view()["focused_block_id"]
    rex("split", "-s", session, "--split=right", "--", "/bin/sh")
    second = view()["focused_block_id"]
    assert first != second and set(positions()) == {first, second}
    pids = {}
    for block, value in [(first, "left"), (second, "right")]:
        shell_line(
            block, f'drag_value={value}; printf \'started:%s:%s\\n\' "$drag_value" "$$"'
        )
        match = until(
            "original shell identity",
            lambda block=block, value=value: re.search(
                rf"^started:{value}:(\d+)$", output(block), re.M
            ),
        )
        pids[block] = match[1]
    right_color = (48, 137, 81)
    paint(second, right_color)

    # The fixture maps its client at (0,0), 930×610, with the default top toolbar.
    left_header, right_header = (90, 65), (555, 65)
    right_bottom = (710, 586)
    before = positions()
    observer, window = workspace("--session", session, "--read-only")
    until("observer rendered the selected pane", lambda: painted(right_color, 465))
    drag(left_header, right_bottom)
    outside = (998, 250)
    drag(left_header, outside)
    close_window(observer, window)
    assert len(state()["windows"]) == 1 and positions() == before
    assert view()["focused_block_id"] == second

    process, window = workspace("--session", session)
    until(
        "writable workspace rendered the selected pane",
        lambda: painted(right_color, 465),
    )
    # Type in the same burst as a click, before a focus RPC can round-trip.
    # A user's first characters must never reach the previously selected shell.
    click(left_header, "leftproof")
    until(
        "header click selected first pane", lambda: view()["focused_block_id"] == first
    )
    until(
        "first keystrokes reached the clicked shell",
        lambda: "leftproof" in output(first),
    )
    assert "leftproof" not in output(second), output(second)
    rex("send", "-s", session, "-b", first, "\x15")
    assert positions() == before
    click(right_header, "rightproof")
    click(left_header, "backleft")
    until(
        "rapid return kept left input in left PTY", lambda: "backleft" in output(first)
    )
    until(
        "rapid return kept right input in right PTY",
        lambda: "rightproof" in output(second),
    )
    assert "rightproof" not in output(first) and "backleft" not in output(second)
    for block in (first, second):
        rex("send", "-s", session, "-b", block, "\x15")
    click(right_header)
    until("second pane selected", lambda: view()["focused_block_id"] == second)
    click((854, 65))
    until("header zoom control", lambda: view().get("zoomed_block_id") == second)
    click((854, 65))
    until("header unzoom control", lambda: not view().get("zoomed_block_id"))
    time.sleep(0.35)
    drag((90, 129), (725, 300))
    assert positions() == before
    drag(left_header, (225, 300))
    assert positions() == before
    drag(left_header, right_bottom, cancel=True)
    assert positions() == before

    drag((465, 300), (520, 300))
    until("divider resize", lambda: 0.54 < layout()["split"]["ratio"] < 0.59)
    assert positions()[first][0] == 0 and len(positions()) == 2

    before = positions()
    drag(left_header, (725, 307))
    until(
        "center drop swapped the two panes",
        lambda: positions() == {first: before[second], second: before[first]},
    )

    # Restore the layout with a flick. The drop target must already be listening
    # when the first drag motion and button release arrive before the next frame.
    time.sleep(0.35)
    pointer(right_header)
    xtest.fake_input(display, X.ButtonPress, 1)
    xtest.fake_input(display, X.MotionNotify, x=225, y=307)
    xtest.fake_input(display, X.ButtonRelease, 1)
    display.sync()
    until("fast header drop swapped the panes back", lambda: positions() == before)

    def rect(block):
        x, y, w, h = positions()[block]
        return 4 + 922 * x, 42 + 564 * y, 922 * w, 564 * h

    def move_to(source, destination, rel_x, rel_y):
        # Acknowledgement precedes the last frame of the native layout animation.
        time.sleep(0.35)
        src_x, src_y, _, _ = rect(source)
        x, y, w, h = rect(destination)
        drag(
            (round(src_x + 86), round(src_y + 23)),
            (round(x + rel_x * w), round(y + rel_y * h)),
        )

    for edge, rel_x, rel_y, axis, before_target in [
        ("bottom", 0.5, 0.92, 1, False),
        ("right", 0.92, 0.5, 0, False),
        ("top", 0.5, 0.08, 1, True),
        ("left", 0.08, 0.5, 0, True),
    ]:
        move_to(first, second, rel_x, rel_y)

        def placed(axis=axis, before_target=before_target):
            tiles = positions()
            return (
                set(tiles) == {first, second}
                and tiles[first][1 - axis] == tiles[second][1 - axis]
                and tiles[first][axis] != tiles[second][axis]
                and (tiles[first][axis] < tiles[second][axis]) == before_target
            )

        until(f"{edge} drop changed split orientation and placement", placed)

    rex("split", "-s", session, "-b", second, "--split=below", "--", "/bin/sh")
    third = view()["focused_block_id"]
    assert third not in pids
    move_to(first, third, 0.92, 0.5)

    def nested():
        tiles = positions()
        return (
            set(tiles) == {first, second, third}
            and tiles[second][2] == 1
            and tiles[first][1] == tiles[third][1] > tiles[second][1]
            and tiles[first][0] > tiles[third][0]
        )

    until("drop beside a nested target preserved its sibling", nested)
    for block, value in [(first, "left"), (second, "right")]:
        shell_line(block, 'printf \'moved:%s:%s\\n\' "$drag_value" "$$"')
        until(
            "same live shell after drag",
            lambda block=block, value=value: f"moved:{value}:{pids[block]}"
            in output(block),
        )
    destination = json.loads(
        rex(
            "api",
            "call",
            "-s",
            session,
            "session.new_window",
            json.dumps(
                {
                    "window_label": "Landing",
                    "focus": False,
                    "layout": {"block": {"flavor": "com.superlogical.terminal.shell"}},
                }
            ),
        )
    )
    destination_marker = (77, 110, 156)
    paint(destination["block_ids"][0], destination_marker)
    tab_point = until(
        "destination in the top tab strip",
        lambda: next(
            (
                (round(x), round(y))
                for word, x, y in settings_words(window, display)
                if word == "landing" and y < 42
            ),
            None,
        ),
    )
    client = next(
        c["client_id"]
        for c in json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
            "clients"
        ]
        if c["principal"].get("pid") == process.pid
    )
    rex(
        "-C",
        client,
        "do",
        "-s",
        session,
        "client.setting.interface.toolbar.auto_hide_toolbar",
        "--args",
        '{"value":"onHover"}',
    )
    pointer((240, 150))
    until(
        "auto-hidden toolbar disappeared before the drag",
        lambda: not any(
            word == "landing" and y < 42
            for word, _, y in settings_words(window, display)
        ),
    )

    source_rect = positions()[first]
    source = (
        round(4 + 922 * source_rect[0] + 85),
        round(4 + 602 * source_rect[1] + 17),
    )
    pointer(source)
    xtest.fake_input(display, X.ButtonPress, 1)
    display.sync()
    try:
        pointer(tab_point)
        until(
            "holding over a newly shown top tab opens it before release",
            lambda: view()["window_id"] == destination["window_id"]
            and painted(destination_marker, 0),
        )
        pointer((856, 310))
    finally:
        xtest.fake_input(display, X.ButtonRelease, 1)
        display.sync()
    until(
        "the pane drops beside the destination pane after hovering over its tab",
        lambda: set(positions()) == {first, destination["block_ids"][0]}
        and positions()[first][0] > positions()[destination["block_ids"][0]][0],
    )
    print("PASS native top tab hover opens the destination during a pane drag")

    def tabs():
        return {
            tab["window_id"]: {
                b["block_id"] for layer in tab["layers"] for b in layer["blocks"] or []
            }
            for tab in state()["windows"]
        }

    def children():
        return {w for w, pid in windows() if pid[0] == process.pid and w != window}

    # The auto-hidden toolbar leaves the headers at the top of the client.
    marker = (203, 76, 118)
    paint(first, marker)
    until("dragged shell is on the right", lambda: painted(marker, 465))
    # Wait for the header to finish sliding into place after the tab drop.
    time.sleep(0.35)
    before = tabs()
    header = (550, 21)
    drag(header, outside, cancel=True)
    time.sleep(0.1)
    drag(header, (936, 200))
    time.sleep(0.1)
    assert tabs() == before and not children()
    drag(header, outside)
    (child,) = until("pane opens its own native window", children)
    remaining = destination["block_ids"][0]
    before[destination["window_id"]] = {remaining}
    after = tabs()
    (created,) = after.keys() - before.keys()
    assert after == {**before, created: {first}}, after
    child.configure(x=0, y=0, width=930, height=610, stack_mode=X.Above)
    child.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    until("detached pane fills its tab", lambda: painted(marker, 0))
    click((100, 160), "tornout")
    until(
        "detached keyboard reaches the original shell",
        lambda: "tornout" in output(first),
    )
    shell_line(first, '\x15printf \'torn:%s:%s\\n\' "$drag_value" "$$"')
    until(
        "shell survived tear-out", lambda: f"torn:left:{pids[first]}" in output(first)
    )

    # With another window open the drag uses X11's cross-window routing.
    # Tearing out the remaining pane must reuse its now single-pane tab.
    window.configure(stack_mode=X.Above)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    until(
        "sibling stayed in the original window", lambda: painted(destination_marker, 0)
    )
    drag((90, 21), outside)
    until("single pane opens its existing tab", lambda: len(children()) == 2)
    assert tabs() == after
    for detached in children():
        dismiss_window(detached)
    until("both detached tabs return to the original window", lambda: not children())
    assert tabs() == after
    print("PASS pane tear-out preserves the live shell and reuses single-pane tabs")
    close_window(process, window)
