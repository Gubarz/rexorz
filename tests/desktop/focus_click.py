"""Keep pane and window activation clicks out of mouse-reporting terminals."""

import json
import re
import sys

from Xlib import X
from Xlib.ext import xtest


TERMINAL_RECEIVER = r"""
import os
import sys
import tty

tty.setraw(0)
with open(sys.argv[1], "wb", buffering=0) as received:
    os.write(1, b"\x1b[?1003h\x1b[?1006hFOCUS CLICK READY\r\n")
    while data := os.read(0, 4096):
        received.write(data)
"""

MOUSE_REPORT = re.compile(rb"\x1b\[<(\d+);\d+;\d+([Mm])")


def check_focus_click(directory, rex, workspace, close_window, display, key, until):
    first_log, second_log = (directory / name for name in ("left-input", "right-input"))

    def command(log):
        return "--shell=none", "--", sys.executable, "-c", TERMINAL_RECEIVER, str(log)

    session = json.loads(rex("new", "--json", "focus-click", *command(first_log)))[
        "session_id"
    ]

    def focused_block():
        view = json.loads(rex("api", "call", "-s", session, "session.view"))
        return view["windows"][0]["focused_block_id"]

    first = focused_block()
    second = json.loads(
        rex("split", "-s", session, "--json", "--focus=false", *command(second_log))
    )["block_ids"][0]
    assert focused_block() == first

    process, window = workspace("--session", session)
    until(
        "both mouse-reporting terminals",
        lambda: all(
            "FOCUS CLICK READY" in rex("capture", "-s", session, "-b", block)
            for block in (first, second)
        ),
    )

    def owns_terminal(block):
        reply = json.loads(
            rex(
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.terminal.size",
                json.dumps({"block_id": block, "args": {}}),
            )
        )
        return reply["owner"]

    until(
        "both GPUI terminal grids",
        lambda: all(owns_terminal(block) for block in (first, second)),
    )
    key("l")
    until(
        "initial terminal receives keyboard input",
        lambda: b"l" in first_log.read_bytes(),
    )

    root = display.screen().root
    origin = root.translate_coords(window, 0, 0)
    geometry = window.get_geometry()
    point = (origin.x + geometry.width * 3 // 4, origin.y + geometry.height // 2)

    def pointer(event, detail=0, at=None):
        x, y = at or point
        xtest.fake_input(display, event, detail, x=x, y=y)
        display.sync()

    def check_reports(label, offset, barrier, expected):
        key(barrier)
        data = until(
            label,
            lambda: (
                input_bytes
                if (input_bytes := second_log.read_bytes()[offset:]).endswith(
                    barrier.encode()
                )
                else None
            ),
        )
        reports = [(int(code), ending) for code, ending in MOUSE_REPORT.findall(data)]
        assert reports == expected, (label, reports, data)

    pointer(X.MotionNotify)
    offset = second_log.stat().st_size
    pointer(X.ButtonPress, 1)
    until("press focused the second pane", lambda: focused_block() == second)
    pointer(X.MotionNotify, at=(point[0] + 32, point[1] + 16))
    pointer(X.ButtonRelease, 1)
    check_reports("focus press, drag and release were consumed", offset, "r", [])

    offset = second_log.stat().st_size
    pointer(X.ButtonPress, 1)
    pointer(X.MotionNotify, at=(point[0] + 64, point[1] + 32))
    pointer(X.ButtonRelease, 1)
    check_reports(
        "the next press, drag and release reached the terminal",
        offset,
        "s",
        [(0, b"M"), (32, b"M"), (0, b"m")],
    )

    offset = second_log.stat().st_size
    root.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    assert display.get_input_focus().focus.id == root.id

    def grabbed_press():
        while display.pending_events():
            event = display.next_event()
            if event.type == X.ButtonPress:
                return event
        return None

    root.grab_button(
        1,
        X.AnyModifier,
        False,
        X.ButtonPressMask,
        X.GrabModeSync,
        X.GrabModeAsync,
        X.NONE,
        X.NONE,
    )
    try:
        pointer(X.ButtonPress, 1)
        event = until("window manager grabbed activation press", grabbed_press)
        window.set_input_focus(X.RevertToParent, event.time)
        display.allow_events(X.ReplayPointer, event.time)
        display.sync()
    finally:
        root.ungrab_button(1, X.AnyModifier)
        pointer(X.ButtonRelease, 1)
    check_reports("the replayed activation press was consumed", offset, "t", [])

    offset = second_log.stat().st_size
    pointer(X.ButtonPress, 1)
    pointer(X.ButtonRelease, 1)
    check_reports(
        "the press after activation reached the terminal",
        offset,
        "u",
        [(0, b"M"), (0, b"m")],
    )
    close_window(process, window)
