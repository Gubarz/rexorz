"""Drag client-decorated window edges with a real X11 or nested Wayland seat."""

import subprocess
import time

from PIL import ImageGrab
from Xlib import X
from Xlib.ext import xtest
from workspace import until


def check_rounded_corners(seat, container, geometry, origin):
    x, y, width, height = geometry
    x, y = x + origin.x, y + origin.y

    def grab():
        return ImageGrab.grab(xdisplay=seat.get_display_name()).convert("RGB")

    def opacity(value):
        subprocess.run(
            ["swaymsg", "-q", f"[con_id={container}] opacity {value}"], check=True
        )

    opacity(0)
    time.sleep(0.15)
    behind = grab()
    opacity(1)

    def rounded():
        shot = grab()
        visible_inside = False
        for left, top in ((True, True), (False, True), (True, False), (False, False)):
            edge = (x + (1 if left else width - 2), y + (1 if top else height - 2))
            inside = (
                x + (13 if left else width - 14),
                y + (13 if top else height - 14),
            )
            if shot.getpixel(edge) != behind.getpixel(edge):
                return False
            visible_inside |= shot.getpixel(inside) != behind.getpixel(inside)
        return visible_inside

    until("four transparent window corners", rounded)


def check_window_resize(seat, wayland, find, perform):
    root = seat.screen().root
    output = root
    if wayland:
        output = until(
            "nested Sway output",
            lambda: next(
                (
                    w
                    for w in root.query_tree().children
                    if w.get_attributes().map_state == X.IsViewable
                    and w.get_geometry().width >= 700
                ),
                None,
            ),
        )
        output.set_input_focus(X.RevertToParent, X.CurrentTime)
        seat.sync()
    else:
        # Observe the client request on the same root where Openbox receives it.
        # Keep the first motion behind that request even on a busy desktop.
        root.change_attributes(event_mask=X.SubstructureNotifyMask)
        moveresize = seat.intern_atom("_NET_WM_MOVERESIZE")
    output_origin = root.translate_coords(output, 0, 0)

    def drag(x, y, dx, dy, settled=None):
        def move(x, y):
            xtest.fake_input(
                seat, X.MotionNotify, x=x + output_origin.x, y=y + output_origin.y
            )
            seat.sync()

        move(x, y)
        time.sleep(0.12)
        xtest.fake_input(seat, X.ButtonPress, 1)
        seat.sync()
        if not wayland and settled is not None:

            def requested_resize():
                while seat.pending_events():
                    event = seat.next_event()
                    if (
                        event.type == X.ClientMessage
                        and event.client_type == moveresize
                    ):
                        return True
                return False

            until("Rex interactive move/resize request", requested_resize)
        time.sleep(0.12)
        # A single displacement keeps the nested X11 backend from coalescing
        # intermediate events as Sway negotiates each toplevel configure.
        move(x + dx, y + dy)
        if settled is not None:
            deadline = time.monotonic() + 1.5
            while not settled() and time.monotonic() < deadline:
                time.sleep(0.03)
        else:
            time.sleep(0.12)
        xtest.fake_input(seat, X.ButtonRelease, 1)
        seat.sync()
        time.sleep(0.12)

    failures = []
    if wayland:
        perform("client.setting.interface.appearance.style", value="classic")
    for title in ("Rexorz", "Rexorz Settings"):
        if title == "Rexorz Settings":
            perform("client.settings")
        window = until(title, lambda title=title: find(title))
        if wayland:
            assert window["shell"] == "xdg_shell", window["shell"]
            # Tiled clients delegate border drags to Sway. Test a floating surface.
            subprocess.run(
                [
                    "swaymsg",
                    "-q",
                    f"[con_id={window['id']}] floating enable, "
                    "border csd, move position 0 0",
                ],
                check=True,
            )
            until(
                "floating client frame for " + title,
                lambda title=title: (
                    (node := find(title))["type"] == "floating_con"
                    and node["border"] == "csd"
                ),
            )
        else:
            hints = window.get_full_property(
                seat.intern_atom("_MOTIF_WM_HINTS"), X.AnyPropertyType
            )
            assert (
                hints and hints.value[0] & 2 and hints.value[2] == 0
            ), "GPUI did not select a client frame under Openbox"

        def geometry(title=title, window=window):
            if wayland:
                node = find(title)
                rect = node["rect"]
                client = node["window_rect"]
                return (
                    rect["x"] + client["x"],
                    rect["y"] + client["y"],
                    client["width"],
                    client["height"],
                )
            bounds = window.get_geometry()
            origin = root.translate_coords(window, 0, 0)
            return origin.x, origin.y, bounds.width, bounds.height

        time.sleep(0.3)
        # Begin by shrinking, leaving room to grow even on a small output.
        for edge, horizontal, vertical, direction in (
            ("right", 1, 0, -1),
            ("bottom-right", 1, 1, -1),
            ("top-left", -1, -1, -1),
            ("top", 0, -1, 1),
            ("left", -1, 0, 1),
            ("bottom-left", -1, 1, -1),
            ("bottom", 0, 1, 1),
            ("top-right", 1, -1, -1),
        ):
            x, y, width, height = geometry()
            px = x + {-1: 2, 0: width // 2, 1: width - 2}[horizontal]
            py = y + {-1: 2, 0: height // 2, 1: height - 2}[vertical]
            screen = output.get_geometry()
            assert 0 <= px < screen.width and 0 <= py < screen.height, (
                title,
                edge,
                px,
                py,
                screen,
            )
            dx, dy = direction * 42 * horizontal, direction * 32 * vertical
            expected = (
                x + (dx if horizontal < 0 else 0),
                y + (dy if vertical < 0 else 0),
                width + dx * horizontal,
                height + dy * vertical,
            )

            def settled(expected=expected):
                return all(
                    abs(a - b) <= 1 for a, b in zip(geometry(), expected, strict=True)
                )

            drag(px, py, dx, dy, settled)
            deadline = time.monotonic() + 1
            while time.monotonic() < deadline:
                actual = geometry()
                if all(abs(a - b) <= 1 for a, b in zip(actual, expected, strict=True)):
                    break
                time.sleep(0.03)
            else:
                failures.append(
                    f"{title} {edge} drag from {(x,y,width,height)} wanted {expected}, got {actual}"
                )
                continue
            print(
                f"PASS {title} {edge} drag resized {width}x{height} to {actual[2]}x{actual[3]}",
                flush=True,
            )
            if wayland and edge == "right":
                check_rounded_corners(seat, window["id"], actual, output_origin)
                print(f"PASS {title} has four rounded corners", flush=True)
        interior = geometry()
        x, y, width, height = interior
        drag(x + width // 2, y + height // 2, -20, -16)
        assert geometry() == interior, f"{title} resized from inside its content"
    assert not failures, "\n".join(failures)
