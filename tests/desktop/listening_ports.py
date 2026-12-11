"""Exercise the listening ports picker in an isolated SSH workspace."""

import io
import json
from pathlib import Path
import shlex
import shutil
import socket
import subprocess
import sys
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, build_opener

from PIL import ImageGrab, ImageOps
from Xlib import X, XK
from Xlib.ext import xtest

from ssh_forward import ssh_workspace


def check_listening_ports(
    binary, directory, cleanup, env, until, stop, skip, read_clipboard
):
    if not shutil.which("tesseract"):
        skip("install tesseract for the listening ports picker check")

    rex, session, window, display, _, _ = ssh_workspace(
        binary, directory, cleanup, env, until, stop, skip
    )
    view = json.loads(rex("api", "call", "-s", session, "session.view"))
    active = next(
        tab for tab in view["windows"] if tab["window_id"] == view["active_window_id"]
    )
    pane = active["focused_block_id"]

    def key(*names):
        codes = [display.keysym_to_keycode(XK.string_to_keysym(name)) for name in names]
        assert all(codes), names
        for kind, sequence in ((X.KeyPress, codes), (X.KeyRelease, reversed(codes))):
            for code in sequence:
                xtest.fake_input(display, kind, code)
                display.sync()

    def type_text(value):
        for char in value:
            key("space" if char == " " else char)

    def picker_text():
        center = window.get_geometry().width // 2
        shot = ImageGrab.grab(
            (center - 280, 53, center + 280, 370), xdisplay=display.get_display_name()
        ).convert("L")
        image = ImageOps.autocontrast(shot.resize((shot.width * 3, shot.height * 3)))
        output = io.BytesIO()
        image.save(output, format="PNG")
        words = subprocess.check_output(
            ["tesseract", "stdin", "stdout", "--psm", "11"],
            input=output.getvalue(),
            stderr=subprocess.DEVNULL,
        )
        return " ".join(words.decode().lower().split())

    def open_picker():
        def palette_visible():
            if "search commands" in picker_text():
                return True
            key("Super_L", "Shift_L", "p")

        until("command palette input ready", palette_visible)
        type_text("forward port")
        key("Return")
        until(
            "the Listening Ports command in the Forward Port menu",
            lambda: "show listening ports" in picker_text(),
        )
        type_text("listening ports")
        key("Return")

    open_picker()
    until(
        "the empty listening ports picker",
        lambda: "no listening ports found" in picker_text(),
    )

    ready = directory / "listening-ports-ready"
    with socket.socket() as lease:
        lease.bind(("127.0.0.1", 0))
        port = lease.getsockname()[1]
        command = shlex.join(
            [
                sys.executable,
                str(Path(__file__).with_name("ssh_forward.py")),
                str(port),
                str(ready),
            ]
        )
        rex("send", "-s", session, "-b", pane, command + "\n")
        until("the private HTTP listener started", ready.exists)

    address = f"127.0.0.1:{port}"

    def listener_displayed():
        content = picker_text()
        return address in content.replace(" ", "") and "ssh_forward" in content

    until(
        "the live listener address and process appeared", listener_displayed, seconds=12
    )
    type_text("unmatched")
    until("a query without results", lambda: "no matching listeners" in picker_text())
    key("Control_L", "a")
    type_text("ssh")
    until("the process filter matched the live listener", listener_displayed)
    key("Return")
    until(
        "the selected listener was copied", lambda: read_clipboard(display) == address
    )

    open_picker()
    until("the listener was available to open", listener_displayed)
    activation_log = directory / "activated"
    assert not activation_log.exists(), "copying a listener unexpectedly opened it"
    key("Control_L", "Return")
    opened = until(
        "the forwarded listener URL reached the portal",
        lambda: activation_log.read_text().strip() if activation_log.exists() else None,
    )
    url = urlsplit(opened)
    assert (url.scheme, url.port) == ("http", port), opened
    assert url.hostname in ("localhost", "127.0.0.1", "::1"), opened
    with build_opener(ProxyHandler({})).open(opened, timeout=3) as response:
        assert b"remote /" in response.read(), opened

    open_picker()
    until("the listener and its process were still visible", listener_displayed)
    rex("send-key", "-s", session, "-b", pane, "ctrl+c")
    until(
        "the stopped listener was removed without reopening the picker",
        lambda: "no listening ports found" in picker_text(),
        seconds=12,
    )

    def released():
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=1):
                return False
        except ConnectionRefusedError:
            return True

    until("the HTTP listener's forward released its local port", released, seconds=12)
