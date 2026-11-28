"""Exercise terminal selection autoscroll and pager wheel input on X11."""

import json
import shlex
import subprocess
import time

from PIL import Image, ImageChops, ImageGrab
from Xlib import X
from Xlib.ext import xtest


def check_terminal_pointer(directory, rex, workspace, close_window, x, key, until):
    session = json.loads(
        rex("new", "--json", "terminal-pointer", "--shell=none", "--", "/bin/sh")
    )["session_id"]
    process, window = workspace("--session", session)
    origin = x.screen().root.translate_coords(window, 0, 0)
    geometry = window.get_geometry()
    center = (origin.x + geometry.width // 2, origin.y + geometry.height // 2)
    bounds = (
        origin.x,
        origin.y,
        origin.x + geometry.width,
        origin.y + geometry.height,
    )

    def send(command):
        rex("send", "-s", session, command + "\n")

    def pointer(event, detail=0, at=center):
        xtest.fake_input(x, event, detail, x=at[0], y=at[1])
        x.sync()

    def top_line():
        return next(iter(rex("capture", "-s", session).splitlines()), "")

    def locate_marker(rgb):
        screenshot = ImageGrab.grab(bounds, xdisplay=x.get_display_name()).convert(
            "RGB"
        )
        red, green, blue = ImageChops.difference(
            screenshot, Image.new("RGB", screenshot.size, rgb)
        ).split()
        mask = ImageChops.lighter(red, ImageChops.lighter(green, blue)).point(
            lambda value: 0 if value else 255
        )
        if area := mask.getbbox():
            left, top, _, bottom = area
            return origin.x + left + 2, origin.y + (top + bottom) // 2

    def marked(text, color):
        red, green, blue = color
        return f"\x1b[48;2;{red};{green};{blue}m{text}\x1b[0m"

    lines = directory / "pager.txt"
    for option, color in (("", (126, 63, 35)), ("--mouse", (63, 35, 126))):
        lines.write_text(
            marked("Pager row 001", color)
            + "\n"
            + "".join(f"Pager row {i:03}\n" for i in range(2, 301))
        )
        send(f"TERM=xterm-256color LESS= less -R {option} {shlex.quote(str(lines))}")
        until("first page in less", lambda color=color: locate_marker(color))
        pointer(X.MotionNotify)
        pointer(X.ButtonPress, 5)
        pointer(X.ButtonRelease, 5)
        until(
            f"wheel down in less {option}",
            lambda: (line := top_line()).startswith("Pager row")
            and line != "Pager row 001",
        )
        pointer(X.ButtonPress, 4)
        pointer(X.ButtonRelease, 4)
        until(f"wheel up in less {option}", lambda: top_line() == "Pager row 001")
        key("q")
        until(
            "less returned to the shell", lambda: not top_line().startswith("Pager row")
        )

    def primary_selection():
        return subprocess.run(
            ["xclip", "-o", "-selection", "primary"],
            capture_output=True,
            text=True,
            timeout=2,
        ).stdout

    def drag_to_edge(start, y):
        end = (start[0], y)
        pointer(X.MotionNotify, at=start)
        pointer(X.ButtonPress, 1, at=start)
        pointer(X.MotionNotify, at=end)
        time.sleep(0.9)
        pointer(X.ButtonRelease, 1, at=end)

    markers = {255: (92, 50, 143), 295: (45, 143, 130)}
    history = directory / "scrollback.txt"
    with history.open("w") as contents:
        for i in range(300):
            row = f"ROW-{i:03}"
            if i in markers:
                row = marked(row, markers[i])
            contents.write(row + "\n")
    send(f"cat {shlex.quote(str(history))}")
    start = until("live terminal marker", lambda: locate_marker(markers[295]))
    drag_to_edge(start, origin.y + 3)
    until(
        "upward selection includes history and retains the original anchor",
        lambda: "ROW-255\n" in (text := primary_selection()) and text.endswith("\nR"),
    )

    # Clear the selection so the history marker's own background is visible.
    pointer(X.MotionNotify)
    pointer(X.ButtonPress, 1)
    pointer(X.ButtonRelease, 1)
    start = until("marker in scrolled history", lambda: locate_marker(markers[255]))
    drag_to_edge(start, origin.y + geometry.height - 1)
    until(
        "downward selection returns toward live output with its history anchor",
        lambda: (text := primary_selection()).startswith("ROW-255\n")
        and "\nROW-296\n" in text,
    )
    close_window(process, window)
