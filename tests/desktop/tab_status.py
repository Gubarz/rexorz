"""Check sidebar activity messages, title restoration and previews."""

import base64
import json
import os
from pathlib import Path
import shlex
from time import sleep

from PIL import ImageGrab
from Xlib import X
from Xlib.ext import xtest

from prior_settings import settings_click, words


def prepare_tab_status(directory):
    preferences = directory / "rexorz" / "preferences.json"
    preferences.parent.mkdir(exist_ok=True)
    preferences.write_text(
        json.dumps(
            {
                "toolbar_layout": "top",
                "sidebar_visible": True,
                "sidebar_width": 480,
                "options": {
                    "client.setting.interface.animation.style": "natural",
                    "client.setting.notifications.activity.system_notifications": False,
                },
            }
        )
    )


def check_tab_status(rex, session, view, display, until, titled_window, dismiss_window):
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

    def report(state, message):
        encoded = base64.b64encode(message.encode()).decode()
        code = f"\\033]7501;state={state}:msg={encoded}\\007"
        rex(
            "send",
            "-s",
            session,
            "-b",
            block,
            f"printf {shlex.quote(code)}; sleep 0.5\n",
        )
        until(
            f"{state} program status",
            lambda: any(
                record.get("msg") == message and record.get("state") == state
                for record in call(
                    "com.superlogical.terminal.program_status", block_id=block, args={}
                )["records"]
                or []
            ),
        )

    report("blocked", "Input needs response")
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
        until("sidebar activity message replaces a short title", readable)
        call(
            "session.set_window_label",
            window_id=tab,
            label="rex-client · " * 8 + "long window title",
        )
        until("complete sidebar activity message over a long title", readable)
        assert not any("rex-client" in text for text, _, _ in seen)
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

    call("session.set_window_label", window_id=tab, label="Anchor")

    def sidebar_text():
        return "".join(text for text, _, _ in words((0, 44, width, 250), psm=11))

    report("error", "Failure while trying to open the document in Orchard")
    until("error message replaces tab title", lambda: "failure" in sidebar_text())
    assert "anchor" not in sidebar_text()
    until(
        "end of long error message scrolls into view",
        lambda: "orchard" in sidebar_text(),
    )
    until("message returns to the start", lambda: "failure" in sidebar_text())

    def message_pixels():
        return ImageGrab.grab(
            (42, 138, 210, 164), xdisplay=display.get_display_name()
        ).tobytes()

    settled = message_pixels()
    sleep(2.8)
    assert message_pixels() == settled, "long tab message kept scrolling while idle"
    report("done", "Finished")
    until("title restored on completion", lambda: "anchor" in sidebar_text())
    print("PASS long error scrolls and completion restores tab title")

    script = (
        'mkdir -p "$HOME/Orchard" && cd "$HOME/Orchard" && '
        r"""printf '\033]7;file://localhost%s\007' "$PWD"; """
        """while IFS= read -r report; do printf '%s' "$report"; done"""
    )
    pane = call(
        "session.new_window",
        window_label="Willow",
        focus=False,
        layout={
            "block": {
                "flavor": "com.superlogical.terminal.shell",
                "options": {"shell": "none", "command": ["/bin/bash", "-c", script]},
            }
        },
    )["block_ids"][0]

    def report_preview(message, record_id=None):
        encoded = base64.b64encode(message.encode()).decode()
        task = base64.b64encode(b"Review branch").decode()
        extra = f":id={record_id}" if record_id else ""
        code = (
            "\x1b]2;Antigravity CLI · Review branch\x07"
            f"\x1b]7501;state=working:app=antigravity:title={task}:msg={encoded}:progress=45{extra}\x07\n"
        )
        rex("send", "-s", session, "-b", pane, code)
        until(
            "program status in the background tab",
            lambda: any(
                row.get("msg") == message
                for row in call(
                    "com.superlogical.terminal.program_status", block_id=pane, args={}
                )["records"]
                or []
            ),
        )

    report_preview("Harvest")
    x, y = until(
        "background tab visible in the toolbar",
        lambda: next(
            (
                (round(x), round(y))
                for text, x, y in words((0, 0, 930, 42), psm=11)
                if text == "willow"
            ),
            None,
        ),
    )
    xtest.fake_input(display, X.MotionNotify, x=x, y=y)
    display.sync()

    def preview_words(region, message):
        nonlocal seen
        seen = words(region, psm=11)
        text = "".join(word for word, _, _ in seen)
        if all(marker in text for marker in ("bash", "orchard", message)):
            assert "working" not in text and "45%" not in text, text
            return seen
        return []

    try:
        rows = until(
            "tab preview with program, directory and agent message",
            lambda: preview_words((x + 4, y + 4, x + 338, y + 174), "harvest"),
        )
        text = "".join(word for word, _, _ in rows)
        assert "activity" not in text and "openinwindow" not in text
        assert text.count("antigravity") == text.count("reviewbranch") == 1, text
        hx, hy = next((round(tx), round(ty)) for word, tx, ty in rows if word == "bash")
        assert 0 < hy - y <= 32, "first pane should start next to the pointer"
        xtest.fake_input(display, X.MotionNotify, x=x + 317, y=hy)
        display.sync()

        def status_on_hover(right, center):
            label = words((right - 149, center - 10, right, center + 11), psm=7)
            text = "".join(word for word, _, _ in label)
            return "working" in text and "45%" in text

        until(
            "hovering the preview dot reveals status and progress",
            lambda: status_on_hover(x + 309, hy),
        )
        focused = view()["focused_block_id"]
        xtest.fake_input(display, X.MotionNotify, x=hx, y=hy)
        xtest.fake_input(display, X.ButtonPress, 1)
        display.sync()
        try:
            xtest.fake_input(display, X.MotionNotify, x=hx + 20, y=hy + 85)
            display.sync()
            panel = until(
                "dragging a pane row detaches the live preview",
                lambda: titled_window("Rexorz Activity"),
            )
        finally:
            xtest.fake_input(display, X.ButtonRelease, 1)
            display.sync()
        display.screen().root.warp_pointer(900, 580)
        panel.configure(x=0, y=0, stack_mode=X.Above)
        display.sync()
        geometry = panel.get_geometry()
        report_preview("Sunflower")
        rows = until(
            "detached preview updates after the pointer leaves",
            lambda: preview_words((0, 0, geometry.width, geometry.height), "sunflower"),
        )
        assert view()["window_id"] == tab
        assert view()["focused_block_id"] == focused
        settings_click(display, *next((x, y) for word, x, y in rows if word == "bash"))
        until(
            "preview opens the exact pane", lambda: view()["focused_block_id"] == pane
        )
        dismiss_window(panel)
        print("PASS live preview detaches, updates and navigates to its pane")
        until("preview window closed", lambda: not titled_window("Rexorz Activity"))
        display.screen().root.warp_pointer(451, 57)
        display.sync()
        sleep(1)
        assert not preview_words(
            (455, 62, 789, 230), "sunflower"
        ), "pane header displayed an activity preview"
        rex("send", "-s", session, "-b", pane, "\x1b]9;4;1;70\x07\n")
        sidebar_x = 70
        display.screen().root.warp_pointer(sidebar_x, 180)
        display.sync()
        sidebar = (74, 184, 408, 354)
        rows = until(
            "sidebar tab still previews activity",
            lambda: preview_words(sidebar, "sunflower"),
        )
        print("PASS activity preview appears on tabs and stays off pane headers")

        def has_blue_dot(x, y):
            box = (x - 5, y - 5, x + 5, y + 5)
            image = ImageGrab.grab(box, xdisplay=display.get_display_name()).convert(
                "RGB"
            )
            return sum(n for n, (r, _, b) in image.getcolors() if b - r > 80) > 10

        heading = round(next(y for word, _, y in rows if word == "bash"))
        status_x = sidebar_x + 317
        progress_x = status_x - 26
        display.screen().root.warp_pointer(status_x, heading)
        display.sync()
        until(
            "status label clears both dots",
            lambda: status_on_hover(progress_x - 8, heading),
        )
        assert has_blue_dot(progress_x, heading) and has_blue_dot(status_x, heading)

        display.screen().root.warp_pointer(124, heading)
        display.sync()
        report_preview("Cherry", "review")
        rows = until("both records visible", lambda: preview_words(sidebar, "cherry"))
        for message in ("sunflower", "cherry"):
            (line,) = (round(y) for word, _, y in rows if word == message)
            assert has_blue_dot(status_x, line), f"dot separated from {message}"
    except AssertionError:
        print(f"Preview OCR: {seen}")
        ImageGrab.grab((0, 0, 930, 610), xdisplay=display.get_display_name()).save(
            artifact / "tab-preview.png"
        )
        raise
