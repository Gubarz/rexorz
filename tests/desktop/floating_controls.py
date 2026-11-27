"""Exercise the live floating pane chrome with physical pointer events."""

import json
import time

from Xlib import X, XK
from Xlib.ext import xtest

from prior_actions import cells
from prior_settings import settings_click, settings_words


def check_floating_controls(w):
    old = w.block()
    old_tab = w.view()["window_id"]
    prefix = "client.setting.interface.active_panes."
    w.action("client.tab.new")
    left = w.until(
        "floating fixture tab", lambda: (block := w.block()) != old and block
    )
    container = w.view()["window_id"]

    def layers():
        return w.view()["layers"]

    def floating(block):
        return next(
            (
                layer
                for layer in layers()
                if layer["kind"] == "floating"
                and any(pane["block_id"] == block for pane in layer["blocks"])
            ),
            None,
        )

    def tiles():
        root = next(layer["layout"] for layer in layers() if layer["kind"] == "tiled")
        return cells(root) if root else {}

    def click(x, y, button=1):
        settings_click(w.display, x, y, button=button)

    def double_click(x, y):
        click(x, y)
        time.sleep(0.06)
        click(x, y)

    def choose_menu_item(point, label):
        click(*point, button=3)
        x, y = point
        geometry = w.window.get_geometry()
        menu_left = min(x, geometry.width - 176)
        item = w.until(
            f"{label} in the floating pane menu",
            lambda: next(
                (
                    (column, row)
                    for word, column, row in settings_words(w.window, w.display)
                    if word == label
                    and menu_left < column < menu_left + 172
                    and min(y, geometry.height - 185)
                    < row
                    < min(y + 185, geometry.height)
                ),
                None,
            ),
        )
        click(*item)

    def title(block):
        x, y, _, _ = floating(block)["bounds"]
        return (round(4 + 922 * x + 60), round(42 + 564 * y + 17))

    def columns(block):
        return w.api("com.superlogical.terminal.size", block_id=block, args={}).get(
            "columns", 0
        )

    def drag(start, end, alt=False):
        modifier = w.display.keysym_to_keycode(XK.string_to_keysym("Alt_L"))
        if alt:
            xtest.fake_input(w.display, X.KeyPress, modifier)
        xtest.fake_input(w.display, X.MotionNotify, x=start[0], y=start[1])
        xtest.fake_input(w.display, X.ButtonPress, 1)
        try:
            for step in range(1, 10):
                x, y = (
                    round(a + (b - a) * step / 9)
                    for a, b in zip(start, end, strict=True)
                )
                xtest.fake_input(w.display, X.MotionNotify, x=x, y=y)
                w.display.sync()
                time.sleep(0.025)
        finally:
            xtest.fake_input(w.display, X.ButtonRelease, 1)
            if alt:
                xtest.fake_input(w.display, X.KeyRelease, modifier)
            w.display.sync()

    animation = "client.setting.interface.animation.style"
    original_animation = w.prefs().get("options", {}).get(animation, "snappy")
    w.action(animation, value="off")
    try:
        w.action("pane.split.right")
        right = w.until(
            "second tiled pane", lambda: (block := w.block()) != left and block
        )

        def split_presented():
            before, after = columns(left), columns(right)
            return before if after and abs(before - after) <= 2 else None

        tiled_width = w.until("tiled terminals have their split sizes", split_presented)
        double_click(60, 65)
        w.until(
            "double-click zoomed the inactive title's exact pane",
            lambda: w.view().get("zoomed_block_id") == left,
        )
        zoom_width = w.until(
            "zoomed terminal layout reached the PTY",
            lambda: (width := columns(left)) > tiled_width and width,
        )

        def zoom_presented(block):
            return (
                w.view().get("zoomed_block_id") == block
                and columns(block) >= zoom_width
            )

        def restored(block):
            return (
                not w.view().get("zoomed_block_id") and 0 < columns(block) < zoom_width
            )

        time.sleep(0.55)
        double_click(60, 65)
        w.until(
            "double-click restored the tiled layout",
            lambda: restored(left),
        )
        click(880, 65)
        w.until("Pop Out button floated the inactive pane", lambda: floating(right))
        choose_menu_item(title(right), "in")
        w.until(
            "Pop In context menu restored the same tile",
            lambda: right in tiles() and not floating(right),
        )

        w.action("pane.new_floating")
        block = w.until(
            "new floating pane",
            lambda: (block := w.block()) not in {left, right} and block,
        )
        w.until("floating pane visible", lambda: floating(block))
        if json.loads(w.rex("api", "call", "server.version"))["api_revision"] >= 23:
            w.api("session.zoom_block", block_id=left)
            w.until("zoomed the underlying tile", lambda: zoom_presented(left))
            w.api("session.focus_block", block_id=block)
            w.until(
                "floating focus preserves the tiled zoom",
                lambda: w.shown_block() == block
                and w.view().get("tiled_zoomed_block_id") == left
                and columns(left) >= zoom_width,
            )
            click(60, 65)
            w.until("zoomed tile remains interactive", lambda: w.shown_block() == left)
            w.api("session.zoom_block", block_id=left)
            w.until("restored the tiled split", lambda: restored(left))
        w.action(prefix + "active_border_color", value="brightMagenta")
        w.action(prefix + "active_border_animation", value="off")
        w.action(prefix + "active_border", value=True)
        click(48, 160)
        w.until("pane behind the floating layer focused", lambda: w.block() == left)

        magenta = {(0xD2, 0xA8, 0xFF), (0xA4, 0x75, 0xF9)}
        w.until(
            "tiled ring visible above the floater",
            lambda: set(w.screenshot().crop((448, 70, 469, 88)).getdata()) & magenta,
        )
        assert not set(w.screenshot().crop((448, 175, 469, 270)).getdata()) & magenta

        def hidden():
            layer = floating(block)
            return layer and layer.get("state") == "minimized"

        x, _, width, _ = floating(block)["bounds"]
        click(round(4 + 922 * (x + width) - 47), title(block)[1])
        w.until("header button minimized the inactive floating pane", hidden)
        w.action("pane.minimize_floating")
        w.until("floating pane restored", lambda: not hidden() and w.block() == block)
        choose_menu_item(title(block), "minimize")
        w.until("floating context menu minimized the exact pane", hidden)
        w.action("pane.minimize_floating")
        w.until(
            "floating pane restored for snap",
            lambda: not hidden() and w.block() == block,
        )

        original_tiles = tiles()
        layer_id = floating(block)["layer_id"]
        original_size = floating(block)["bounds"][2:]

        def snapped(bounds):
            layer = floating(block)
            return layer and layer["layer_id"] == layer_id and layer["bounds"] == bounds

        def freed():
            layer = floating(block)
            return (
                layer
                and layer["layer_id"] == layer_id
                and layer["bounds"][1] > 0.10
                and all(
                    abs(a - b) < 0.001
                    for a, b in zip(layer["bounds"][2:], original_size, strict=True)
                )
            )

        drag(title(block), (12, 225), alt=True)
        w.until(
            "Alt allowed free placement at the edge",
            lambda: (layer := floating(block)) and layer["bounds"][0] < 0.01,
        )
        drag(title(block), (12, 225))
        w.until(
            "left-edge snap kept the same floating layer in the left half",
            lambda: snapped([0, 0, 0.5, 1]),
        )
        assert tiles() == original_tiles
        drag(title(block), (327, 277))
        w.until("pulling off the left edge restored the original floating size", freed)
        drag(title(block), (12, 225))
        w.until("restored pane can snap left again", lambda: snapped([0, 0, 0.5, 1]))
        drag(title(block), (917, 225))
        w.until(
            "right-edge snap kept the same floating layer in the right half",
            lambda: snapped([0.5, 0, 0.5, 1]),
        )
        assert tiles() == original_tiles
        drag(title(block), (580, 245), alt=True)
        w.until("pulling off the right edge restored the same original size", freed)
        drag(title(block), (917, 225))
        w.until("restored pane can snap right again", lambda: snapped([0.5, 0, 0.5, 1]))
        drag(title(block), (444, 47))
        w.until(
            "top-edge snap zoomed the floating terminal",
            lambda: zoom_presented(block),
        )
        drag((250, 65), (490, 65))
        assert (
            w.view().get("zoomed_block_id") == block
        ), "horizontal motion should keep the pane zoomed"
        start, end = (320, 65), (400, 275)
        drag(start, end)
        w.until(
            "pulling down from the top restored the original floating size",
            lambda: not w.view().get("zoomed_block_id") and freed(),
        )

        def grip_follows_pointer():
            x, y, width, _ = floating(block)["bounds"]
            grab_x = 4 + 922 * x + width * (start[0] - 4)
            grab_y = 42 + 564 * y + (start[1] - 42)
            return abs(grab_x - end[0]) < 5 and abs(grab_y - end[1]) < 5

        w.until(
            "restored floating title stays under the release point",
            grip_follows_pointer,
        )
        assert tiles() == original_tiles
        drag(title(block), (444, 47))
        w.until(
            "restored floating pane can snap to the top again",
            lambda: zoom_presented(block),
        )
        double_click(60, 65)
        w.until(
            "double-click restored the same floating terminal",
            lambda: floating(block) and restored(block),
        )
        before_minimize = floating(block)["bounds"]
        double_click(*title(block))
        w.until(
            "double-click zoomed the floating title's pane",
            lambda: zoom_presented(block),
        )
        click(880, 65)
        w.until(
            "minimizing a zoomed pane returned to the tiled layout",
            lambda: hidden() and not w.view().get("zoomed_block_id"),
        )
        w.action("pane.minimize_floating")
        w.until(
            "restored floating bounds",
            lambda: not hidden() and snapped(before_minimize),
        )
        x, _, width, _ = before_minimize
        click(round(4 + 922 * (x + width) - 71), title(block)[1])
        w.until(
            "Pop In button tiled the clicked pane",
            lambda: block in tiles() and not floating(block),
        )
        rect = tiles()[block]
        tile_title = (round(4 + 922 * rect[0] + 60), round(42 + 564 * rect[1] + 17))
        choose_menu_item(tile_title, "out")
        w.until("Pop Out context menu floated the same pane", lambda: floating(block))

        w.action("client.tab.new")
        base = w.until(
            "zoomed Pop Out fixture tab",
            lambda: w.view()["window_id"] != container and w.block(),
        )
        w.action("pane.split.right")
        zoomed = w.until("second tiled pane", lambda: w.block() != base and w.block())
        tiled = tiles()[zoomed]
        w.action("pane.zoom")
        w.until("tiled pane was zoomed before Pop Out", lambda: zoom_presented(zoomed))
        click(880, 65)
        popped = w.until(
            "header Pop Out unzoomed the pane",
            lambda: not w.view().get("zoomed_block_id") and floating(zoomed),
        )["bounds"]
        assert abs(popped[2] - tiled[2]) < 0.001 and 0 < popped[3] < 1, popped
        x, y = title(zoomed)
        drag((x, y), (x, y + 65))
        w.until(
            "popped-out pane can be dragged down at the same size",
            lambda: (bounds := floating(zoomed)["bounds"])[1] > popped[1]
            and bounds[2:] == popped[2:],
        )
        w.action("client.tab.close")
        w.until(
            "returned after zoomed Pop Out", lambda: w.view()["window_id"] == container
        )

        w.action("client.tab.new")
        lone = w.until(
            "single-pane tab",
            lambda: (tab := w.view())["window_id"] != container
            and tab["focused_block_id"],
        )
        lone_tab = w.view()["window_id"]
        w.until(
            "sole tiled pane is active in the client", lambda: w.shown_block() == lone
        )
        w.action("pane.float")
        full_float = w.until(
            "sole tiled pane can pop out",
            lambda: floating(lone) if not tiles() else None,
        )["bounds"]
        assert full_float == [0, 0, 1, 1]
        time.sleep(0.15)
        x, y = title(lone)
        drag((x, y), (x, y + 65))
        w.until(
            "a full-size pop-out can be pulled down",
            lambda: (bounds := floating(lone)["bounds"])[1] > full_float[1] + 0.1
            and bounds[3] < 1,
        )
        drag(title(lone), (12, 225))
        w.until(
            "side snap also works without any tiled panes",
            lambda: (layer := floating(lone)) and layer["bounds"] == [0, 0, 0.5, 1],
        )
        drag(title(lone), (444, 47))
        w.until(
            "zoomed the only floating pane",
            lambda: zoom_presented(lone),
        )
        double_click(60, 65)
        w.until(
            "restored the only floating pane",
            lambda: restored(lone),
        )
        choose_menu_item(title(lone), "in")
        w.until(
            "Pop In can move a lone floater into a tiled tab",
            lambda: w.view()["window_id"] != lone_tab
            and lone in tiles()
            and not floating(lone),
        )
        w.action("client.tab.close")
        w.until(
            "returned to floating fixture tab",
            lambda: w.view()["window_id"] == container,
        )
        w.action("pane.new_floating")
        promoted = w.until(
            "float to promote", lambda: floating(w.block()) and w.block()
        )
        drag(title(promoted), (211, 24))
        w.until(
            "a floating pane dropped on the tab strip became a tab",
            lambda: w.view()["window_id"] != container
            and w.block() == promoted
            and promoted in tiles()
            and not floating(promoted),
        )
        w.action("client.tab.close")
        w.until(
            "returned from the promoted tab", lambda: w.view()["window_id"] == container
        )
        print(
            "PASS floating overlay snaps, movable zoomed Pop Out, Pop In, minimize and layer-clipped focus ring",
            flush=True,
        )
    finally:
        w.action(animation, value=original_animation)
        w.action(prefix + "active_border", value=False)
        w.action(prefix + "active_border_animation", value="fade")
        w.api("session.close_window", window_id=container)
        w.api("session.focus_window", window_id=old_tab)
        w.until("returned to original tab", lambda: w.block() == old)
