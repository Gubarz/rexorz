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
        print("PASS sidebar Input needs response with a long title at 257px")
    except AssertionError:
        print(f"Sidebar OCR: {seen}")
        raise
    finally:
        ImageGrab.grab((0, 44, 484, 250), xdisplay=display.get_display_name()).save(
            screenshot
        )
        print(f"Tab status probe: {screenshot}")
