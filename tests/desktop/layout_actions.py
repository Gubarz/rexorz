"""Exercise documented layout actions through the registered desktop client."""

import json
import os
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from PIL import ImageChops, ImageGrab


def check_layout_actions(perform, rex, session, state, view, key, until):
    def blocks(tab):
        return {
            b["block_id"] for layer in tab["layers"] for b in (layer["blocks"] or [])
        }

    def order():
        return [tab["window_id"] for tab in state()["windows"]]

    def api(method, **args):
        return json.loads(rex("api", "call", "-s", session, method, json.dumps(args)))

    source, destination = order()
    assert view()["window_id"] == source and len(blocks(view())) == 2
    original = view()["focused_block_id"]
    (sibling,) = blocks(view()) - {original}
    target = ("-s", session, "-b", original)
    rex("send-key", *target, "ctrl+c")
    rex("send", *target, "printf '%s%s\\n' RexLayout Survives\n")
    until(
        "original process printed marker",
        lambda: "RexLayoutSurvives" in rex("capture", "--trim", *target),
    )
    perform("client.tab.move.forward")
    assert order() == [destination, source]
    perform("client.tab.move.backward")
    assert order() == [source, destination]
    perform("client.tab.move", direction="forward")
    assert order() == [destination, source] and view()["focused_block_id"] == original

    api(
        "session.resize_pane",
        direction="horizontal",
        before_block_id=original,
        after_block_id=sibling,
        ratio=0.27,
    )
    perform("pane.balance")
    assert abs(view()["layers"][0]["layout"]["split"]["ratio"] - 0.5) < 0.0001

    perform("pane.move_to_new_tab")
    new_tab = view()["window_id"]
    assert new_tab not in (source, destination) and blocks(view()) == {original}
    perform("pane.move_to_tab")
    key("Escape")
    assert view()["window_id"] == new_tab and blocks(view()) == {original}
    perform("pane.move_to_tab")
    key("Return")
    until(
        "picker moved original PTY to first destination tab",
        lambda: view()["window_id"] == destination
        and original in blocks(view())
        and new_tab not in order(),
    )
    assert view()["focused_block_id"] == original and len(blocks(view())) == 2
    assert "RexLayoutSurvives" in rex("capture", "--trim", *target)

    (other,) = blocks(view()) - {original}
    rex(
        "send",
        "-s",
        session,
        "-b",
        other,
        "printf '\\033]7501;state=working\\007'; sleep 30\n",
    )
    until(
        "closing candidate reports working",
        lambda: any(
            rec["state"] == "working"
            for rec in (
                api(
                    "com.superlogical.terminal.program_status", block_id=other, args={}
                )["records"]
                or []
            )
        ),
    )

    # The confirmation replaces the center of the workspace. Wait for paint so
    # synthetic input cannot race the server request and end up in the terminal.
    def card_area():
        return ImageGrab.grab(
            (285, 50, 640, 150), xdisplay=os.environ["DISPLAY"]
        ).convert("RGB")

    def difference(a, b):
        pixels = ImageChops.difference(a, b).convert("L").histogram()
        return sum(pixels[12:])

    def settled_card_area():
        # A server layout acknowledgement can precede the last animated frame.
        # Sample until the native pane contents have settled before comparing a sheet.
        previous = card_area()
        since = time.monotonic()

        def settled():
            nonlocal previous, since
            current = card_area()
            if difference(previous, current) > 110:
                since = time.monotonic()
            previous = current
            return current if time.monotonic() - since >= 0.28 else None

        return until("settled workspace before confirmation", settled)

    baseline = settled_card_area()

    def visible():
        return difference(baseline, card_area()) > 1800

    for accepted in (False, True):
        until("terminal visible before bulk close", lambda: not visible())
        with ThreadPoolExecutor(max_workers=1) as executor:
            result = executor.submit(perform, "pane.close_others")
            until(
                "bulk-close confirmation before command completes",
                lambda result=result: not result.done() and visible(),
            )
            if accepted:
                key("Down")
                key("Return")
            else:
                key("Escape")
            try:
                result.result(timeout=4)
            except subprocess.CalledProcessError as error:
                assert not accepted and "cancel" in error.output.lower(), error.output
            else:
                assert accepted
        assert blocks(view()) == ({original} if accepted else {original, other})
    assert source in order() and len(order()) == 2
    perform("client.tab.goto", index=order().index(source) + 1)
    until(
        "source selected before marking unread", lambda: view()["window_id"] == source
    )
    perform("client.tab.unread")
    perform("client.tab.goto", index=order().index(destination) + 1)
    until(
        "destination selected before closing unread tab",
        lambda: view()["window_id"] == destination,
    )
    baseline = settled_card_area()
    with ThreadPoolExecutor(max_workers=1) as executor:
        result = executor.submit(perform, "client.tab.close_others")
        until(
            "unread tab triggered confirmation", lambda: not result.done() and visible()
        )
        key("Escape")
        try:
            result.result(timeout=4)
        except subprocess.CalledProcessError as error:
            assert "cancel" in error.output.lower()
        else:
            raise AssertionError("closing an unread tab ignored cancellation")
    assert source in order()
    # Selecting the previously unread tab acknowledges it and permits the close.
    perform("client.tab.goto", index=order().index(source) + 1)
    until("read tab selected", lambda: view()["window_id"] == source)
    perform("client.tab.goto", index=order().index(destination) + 1)
    until("kept tab selected", lambda: view()["window_id"] == destination)
    perform("client.tab.close_others")
    assert order() == [destination] and blocks(view()) == {original}
