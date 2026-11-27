"""Move minimized floating windows through Settings and physical pointer input."""

import time

from Xlib import X
from Xlib.ext import xtest
from prior_settings import settings_click, settings_words


def check_minimized_corner(w):
    w.action("pane.new_floating")
    block = w.block()
    w.action("pane.minimize_floating")

    def hidden():
        return any(
            layer.get("state") == "minimized"
            and any(b["block_id"] == block for b in layer["blocks"])
            for layer in w.view()["layers"]
        )

    w.until("floating terminal minimized", hidden)
    w.action("client.settings")
    settings = w.until(
        "corner settings window", lambda: w.titled_window("Rexorz Settings")
    )
    settings.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)
    settings.set_input_focus(X.RevertToParent, X.CurrentTime)
    w.display.sync()

    def corner_setting():
        words = settings_words(settings, w.display)
        for text, x, y in words:
            if text == "minimized" and x > 245:
                return x, y
        settings_click(w.display, 850, 640, 5)

    settings_click(
        w.display, *w.until("Minimized Floating Windows row", corner_setting)
    )

    def top_left_button():
        words = settings_words(settings, w.display)
        for text, x, y in words:
            if text == "top" and any(
                t == "left" and 0 < dx - x < 42 and abs(dy - y) < 5
                for t, dx, dy in words
            ):
                return x, y

    settings_click(
        w.display,
        *w.until("Top left choice", top_left_button),
    )
    w.until(
        "Settings saved top left",
        lambda: w.prefs().get("minimized_corner") == "top_left",
    )
    w.dismiss(settings)
    w.until("closed Settings", lambda: not w.titled_window("Rexorz Settings"))
    w.window.set_input_focus(X.RevertToParent, X.CurrentTime)
    w.display.sync()

    def drag(start, end):
        xtest.fake_input(w.display, X.MotionNotify, x=start[0], y=start[1])
        xtest.fake_input(w.display, X.ButtonPress, 1)
        for i in range(1, 15):
            x, y = (
                round(a + (b - a) * i / 14) for a, b in zip(start, end, strict=True)
            )
            xtest.fake_input(w.display, X.MotionNotify, x=x, y=y)
            w.display.sync()
            time.sleep(0.016)
        xtest.fake_input(w.display, X.ButtonRelease, 1)
        w.display.sync()

    for start, end, corner in [
        ((30, 65), (870, 540), "bottom_right"),
        ((902, 583), (810, 110), "top_right"),
        ((902, 65), (70, 540), "bottom_left"),
    ]:
        drag(start, end)
        w.until(
            f"drag placed minimized window at {corner}",
            lambda corner=corner: w.prefs().get("minimized_corner") == corner,
        )
        assert hidden(), "drag restored the floating window"
        time.sleep(0.12)
    settings_click(w.display, 30, 583)
    w.until(
        "click at the new corner restored the same floating terminal",
        lambda: not hidden() and w.block() == block,
    )
