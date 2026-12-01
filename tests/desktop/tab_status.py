"""Check that sidebar tab titles leave activity messages readable."""

import base64
import json
import os
from pathlib import Path
import shlex

from PIL import ImageGrab
from Xlib import X
from Xlib.ext import xtest

from prior_settings import words


def prepare_tab_status(directory):
    preferences = directory / "rexorz" / "preferences.json"
    preferences.parent.mkdir(exist_ok=True)
    preferences.write_text(
        json.dumps(
            {
                "toolbar_layout": "top",
                "sidebar_visible": True,
                "sidebar_width": 480,
                "options": {"client.setting.interface.animation.style": "off"},
            }
        )
    )


def check_tab_status(rex, session, view, display, until):
    tab = view()["window_id"]
    block = view()["focused_block_id"]

    def call(method, **args):
        return json.loads(rex("api", "call", "-s", session, method, json.dumps(args)))

    for direction in ("horizontal", "vertical"):
        call(
            "session.new_split",
            anchor_id=block,
            direction=direction,
            side="after",
            layout={"block": {"flavor": "com.superlogical.terminal.shell"}},
            focus=False,
        )
    call("session.set_window_label", window_id=tab, label="Short title")
    message = "Input needs response"
    encoded = base64.b64encode(message.encode()).decode()
    code = f"\\033]7501;state=blocked:msg={encoded}\\007"
    rex("send", "-s", session, "-b", block, f"printf {shlex.quote(code)}; sleep 0.5\n")
    until(
        "blocked program status",
        lambda: any(
            record.get("msg") == message
            for record in call(
                "com.superlogical.terminal.program_status", block_id=block, args={}
            )["records"]
            or []
        ),
    )
    artifact = Path(os.environ.get("REX_DESKTOP_ARTIFACTS", "/tmp/rexorz-tab-status"))
    artifact.mkdir(parents=True, exist_ok=True)
    screenshot = artifact / "tab-status.png"
    width = 480
    seen = []

    def readable():
        nonlocal seen
        seen = words((0, 44, width, 250), psm=11)
        letters = "".join(c for text, _, _ in seen for c in text if c.isalpha())
        return "inputneedsresponse" in letters

    def aligned_status_dots():
        image = ImageGrab.grab(
            (0, 44, width, 250), xdisplay=display.get_display_name()
        ).convert("RGB")
        evidence = artifact / f"tab-status-{width}.png"
        image.save(evidence)
        pixels = image.load()
        dots = []
        for y in range(image.height):
            xs = [
                x
                for x in range(max(0, width - 80), width)
                if all(
                    abs(actual - expected) <= 25
                    for actual, expected in zip(
                        pixels[x, y], (188, 122, 36), strict=True
                    )
                )
            ]
            if not xs:
                continue
            if dots and y == dots[-1][3] + 1:
                dots[-1] = [
                    min(dots[-1][0], xs[0]),
                    dots[-1][1],
                    max(dots[-1][2], xs[-1]),
                    y,
                ]
            else:
                dots.append([xs[0], y, xs[-1], y])
        assert (
            len(dots) == 2
        ), f"Expected session/tab blocked dots at {width}px; bounds={dots}; {evidence}"
        centers = [(left + right) / 2 for left, _, right, _ in dots]
        assert (
            abs(centers[0] - centers[1]) <= 1
        ), f"Session/tab dot centers at {width}px: {centers}; {evidence}"
        print(f"PASS aligned session/tab status dots at {width}px: {centers}")

    try:
        until("sidebar activity message beside a short title", readable)
        call(
            "session.set_window_label",
            window_id=tab,
            label="rex-client · " * 8 + "long window title",
        )
        until(
            "long sidebar title painted",
            lambda: any(
                "rex" in text for text, _, _ in words((0, 44, width, 250), psm=11)
            ),
        )
        until("complete sidebar activity message beside a long title", readable)
        aligned_status_dots()
        print("PASS sidebar Input needs response with a long title at 480px")
        xtest.fake_input(display, X.MotionNotify, x=484, y=180)
        xtest.fake_input(display, X.ButtonPress, 1)
        display.sync()
        xtest.fake_input(display, X.MotionNotify, x=261, y=180)
        display.sync()
        xtest.fake_input(display, X.ButtonRelease, 1)
        display.sync()
        width = 257
        until("complete sidebar activity message at 257px", readable)
        aligned_status_dots()
        print("PASS sidebar Input needs response with a long title at 257px")
    except AssertionError:
        print(f"Sidebar OCR: {seen}")
        raise
    finally:
        ImageGrab.grab((0, 44, 484, 250), xdisplay=display.get_display_name()).save(
            screenshot
        )
        print(f"Tab status probe: {screenshot}")
