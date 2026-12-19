"""Exercise the X11 system and primary clipboards against real Rex terminals."""

import base64
import io
import json
import os
from pathlib import Path
import select
import shlex
import signal
import subprocess
import sys
import termios
import time
import tty

from PIL import Image, ImageChops, ImageGrab
from Xlib import X, XK
from Xlib.ext import xtest


def prepare_copy_override():
    path = Path.home() / "rexorz" / "shortcuts.json"
    path.parent.mkdir(exist_ok=True)
    path.write_text(
        json.dumps(
            {
                "bindings": [
                    {"action": "client.tab.new", "keys": ["ctrl+t"]},
                    {"action": "pane.copy", "keys": ["ctrl+t"]},
                ],
                "removals": [],
            }
        )
    )


def record_pastes(directory):
    """Capture bracketed paste verbatim while letting the kernel deliver Ctrl+C."""
    original = termios.tcgetattr(0)
    try:
        tty.setraw(0)
        mode = termios.tcgetattr(0)
        mode[3] |= termios.ISIG
        termios.tcsetattr(0, termios.TCSANOW, mode)
        signal.signal(signal.SIGINT, lambda *_: (directory / "interrupted").touch())
        os.write(1, b"\x1b[?2004h")
        with (directory / "received").open("wb", buffering=0) as dest:
            while data := os.read(0, 4096):
                dest.write(data)
    finally:
        termios.tcsetattr(0, termios.TCSANOW, original)


def check_clipboard(directory, rex, session, window, x, until, *, remote=False):
    def session_view():
        return json.loads(rex("api", "call", "-s", session, "session.view"))

    def focused():
        view = session_view()
        tab = next(
            w for w in view["windows"] if w["window_id"] == view["active_window_id"]
        )
        return tab["focused_block_id"]

    def send(block, text):
        rex("send", "-s", session, "-b", block, text)

    def click(xpos, ypos, button=1):
        xtest.fake_input(x, X.MotionNotify, x=xpos, y=ypos)
        xtest.fake_input(x, X.ButtonPress, button)
        xtest.fake_input(x, X.ButtonRelease, button)
        x.sync()

    def key(*names):
        codes = [x.keysym_to_keycode(XK.string_to_keysym(name)) for name in names]
        for code in codes:
            xtest.fake_input(x, X.KeyPress, code)
        for code in reversed(codes):
            xtest.fake_input(x, X.KeyRelease, code)
        x.sync()

    def external_clip(data, target):
        subprocess.run(
            ["xclip", "-i", "-selection", "clipboard", "-target", target],
            input=data,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=True,
        )

    def copied(selection, target="UTF8_STRING"):
        p = subprocess.run(
            ["xclip", "-o", "-selection", selection, "-target", target],
            capture_output=True,
            timeout=2,
        )
        return p.stdout.decode() if p.returncode == 0 else None

    def colored_cells(box, color):
        image = ImageGrab.grab(bbox=box, xdisplay=os.environ["DISPLAY"]).convert("RGB")
        r, g, b = ImageChops.difference(
            image, Image.new("RGB", image.size, color)
        ).split()
        mask = ImageChops.lighter(r, ImageChops.lighter(g, b)).point(
            lambda v: 0 if v else 255
        )
        return mask.getbbox()

    source = focused()
    rex("split", "-s", session, "--split=right", "--", "/bin/sh")
    destination = until(
        "second shell", lambda: (block if (block := focused()) != source else None)
    )
    script = Path(__file__).resolve()
    recorder = shlex.join([sys.executable, str(script), "--record", str(directory)])
    send(
        destination,
        f"printf '\\033[48;2;71;101;174m     \\033[0m\\n'; exec {recorder}\n",
    )
    received = directory / "received"
    until("terminal input recorder", received.exists)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    until(
        "right terminal rendered",
        lambda: colored_cells((460, 0, 930, 610), (71, 101, 174)),
    )
    click(90, 145)
    until("source pane focus", lambda: focused() == source)

    send(
        source,
        "printf '\\033[2J\\033[3;1H\\033[48;2;50;90;125mLabcR\\nLdefR\\nLghiR\\033[0m\\n'\n",
    )
    left, top, right, bottom = until(
        "rendered five columns by three rows",
        lambda: colored_cells((0, 0, 460, 610), (50, 90, 125)),
    )
    dx = round((right - left) * 1.5 / 5)
    dy = round((bottom - top) / 6)
    alt = x.keysym_to_keycode(XK.string_to_keysym("Alt_L"))
    xtest.fake_input(x, X.MotionNotify, x=left + dx, y=top + dy)
    xtest.fake_input(x, X.KeyPress, alt)
    xtest.fake_input(x, X.ButtonPress, 1)
    xtest.fake_input(x, X.MotionNotify, x=right - dx, y=bottom - dy)
    xtest.fake_input(x, X.ButtonRelease, 1)
    xtest.fake_input(x, X.KeyRelease, alt)
    x.sync()
    rectangle = until("Alt-drag copied text", lambda: copied("clipboard"))
    assert rectangle == "abc\ndef\nghi", repr(rectangle)
    until("rectangular X11 PRIMARY", lambda: copied("primary") == rectangle)
    print("PASS Alt-drag copied only the middle three columns", flush=True)

    marker = "REX_SELECTION"
    color = (45, 143, 130)
    suffix = " next token " + "wrapped " * 12 + "end"
    send(
        source,
        f"printf '\\033[2J\\033[H\\033[48;2;45;143;130m{marker}\\033[0m{suffix}\\n'\n",
    )
    left, top, right, bottom = until(
        "rendered source text", lambda: colored_cells((0, 0, 460, 610), color)
    )
    y = (top + bottom) // 2
    word_x = (left + right) // 2
    external_clip(b"before selection", "UTF8_STRING")
    click(word_x, y)
    click(word_x, y)
    until("double click copied the word", lambda: copied("clipboard") == marker)
    time.sleep(0.6)
    for _ in range(3):
        click(word_x, y)
    until(
        "triple click copied the soft-wrapped logical line",
        lambda: copied("clipboard") == marker + suffix,
    )
    time.sleep(0.6)
    cell_width = (right - left) / len(marker)
    next_word = round(right + 3 * cell_width)
    click(next_word, y)
    xtest.fake_input(x, X.ButtonPress, 1)
    xtest.fake_input(x, X.MotionNotify, x=word_x, y=y)
    xtest.fake_input(x, X.ButtonRelease, 1)
    x.sync()
    until(
        "backwards word drag retained whole words",
        lambda: copied("clipboard") == marker + " next",
    )
    time.sleep(0.6)
    print(
        "PASS double-click word, backwards word drag and triple-click wrapped line via physical mouse",
        flush=True,
    )
    xtest.fake_input(x, X.MotionNotify, x=left + 1, y=y)
    xtest.fake_input(x, X.ButtonPress, 1)
    xtest.fake_input(x, X.MotionNotify, x=right - 2, y=y)
    xtest.fake_input(x, X.ButtonRelease, 1)
    x.sync()
    until(
        "selected text automatically available to external apps",
        lambda: copied("clipboard") == marker,
    )
    until("selected text available on X11 PRIMARY", lambda: copied("primary") == marker)
    for target in ("text/plain;charset=utf-8", "text/plain;charset=UTF-8"):
        assert copied("clipboard", target) == marker, target
    copy_keys = [
        (("Control_L", "c"), "Ctrl+C"),
        (("Control_L", "Shift_L", "c"), "Ctrl+Shift+C"),
    ]
    if not remote:
        copy_keys.append((("Control_L", "t"), "remapped Ctrl+T"))
    for chord, label in copy_keys:
        external_clip(b"overwritten", "UTF8_STRING")
        until("external clipboard owner", lambda: copied("clipboard") == "overwritten")
        key(*chord)
        until(
            f"{label} restored the selected text", lambda: copied("clipboard") == marker
        )

    send(
        source,
        "printf '\\033[2J\\033[HREPLACED_TEXT\\033[48;2;68;113;146m      \\033[0m\\n'\n",
    )
    until(
        "new output replaced the selected cells",
        lambda: colored_cells((0, 0, 460, 610), (68, 113, 146)),
    )
    key("Control_L", "Shift_L", "c")
    click(700, 145)
    until("destination pane focus", lambda: focused() == destination)
    after_output = copied("clipboard")
    assert after_output == marker, after_output
    expected = bytearray()

    def expect_paste(text):
        expected.extend(b"\x1b[200~" + text.encode() + b"\x1b[201~")
        until(
            "exact bracketed paste at destination",
            lambda: received.read_bytes() == expected,
        )

    def backdrop():
        image = ImageGrab.grab(bbox=(45, 475, 46, 476), xdisplay=os.environ["DISPLAY"])
        return image.getpixel((0, 0))

    def dialog_fill():
        # Sample the left padding shared by the paste and permission dialogs.
        return ImageGrab.grab(
            bbox=(250, 305, 251, 306), xdisplay=os.environ["DISPLAY"]
        ).getpixel((0, 0))

    def confirm_multiline_paste(recorder, before, *chord):
        undimmed = backdrop()
        for approve in (False, True):
            key(*chord)
            until("multiline paste prompt opened", lambda: backdrop() != undimmed)
            assert recorder.read_bytes() == before
            if approve:
                key("Tab")
            key("Return")
            until("multiline paste prompt closed", lambda: backdrop() == undimmed)
            if not approve:
                assert recorder.read_bytes() == before

    key("Control_L", "Shift_L", "v")
    expect_paste(marker)
    external = "external café Ω"
    external_clip(external.encode(), "UTF8_STRING")
    until("external UTF-8 clipboard contents", lambda: copied("clipboard") == external)
    key("Control_L", "v")
    expect_paste(external)
    key("Shift_L", "Insert")
    expect_paste(marker)
    click(700, 145, button=2)
    expect_paste(marker)
    for _ in range(3):
        click(705, 495)
    key("Control_L", "c")
    until(
        "Ctrl+C interrupted the foreground process", (directory / "interrupted").exists
    )
    assert received.read_bytes() == expected
    print(
        "PASS selection, external clipboard, cross-pane paste, Shift+Insert, middle-click and SIGINT",
        flush=True,
    )
    if not remote:
        tabs = [tab["window_id"] for tab in session_view()["windows"]]
        key("Control_L", "t")
        expected.extend(b"\x14")
        until(
            "remapped Copy reaches an unselected PTY",
            lambda: received.read_bytes() == expected,
        )
        assert [tab["window_id"] for tab in session_view()["windows"]] == tabs
        print(
            "PASS remapped Copy reaches the terminal without opening a tab", flush=True
        )

    def tui_copy(text, stamp, repeat=1):
        # Remote TUIs such as OpenCode write OSC 52 to their PTY. No text is
        # selected in the terminal emulator during this test.
        finished = directory / stamp
        send(
            source,
            shlex.join(
                [sys.executable, str(script), "--osc", text, str(finished), str(repeat)]
            )
            + "\n",
        )
        until("clipboard sequence emitted by TUI", finished.exists)

    tui_copy("background text", "background-copy")
    time.sleep(0.25)
    assert focused() == destination and copied("clipboard") == external
    click(90, 65)
    until("copying TUI in foreground", lambda: focused() == source)
    fragment = 'λ"\n🙂'
    tui_copy(fragment, "large-copy", repeat=65536)
    until(
        "large OSC 52 write reached the system clipboard intact",
        lambda: copied("clipboard") == fragment * 65536,
    )
    tui_text = "Copied from the TUI: café λ\nsecond line"
    tui_copy(tui_text, "foreground-copy")
    until(
        "foreground TUI wrote the system clipboard",
        lambda: copied("clipboard") == tui_text,
    )
    click(700, 145)
    until("TUI paste destination", lambda: focused() == destination)
    confirm_multiline_paste(received, expected, "Control_L", "v")
    expect_paste(tui_text)
    print(
        "PASS split OSC 52, background isolation and bracketed multiline Cancel/Paste",
        flush=True,
    )

    if not remote:
        undimmed = backdrop()
        risky = "paste with a control character\x07"
        external_clip(risky.encode(), "UTF8_STRING")
        until("clipboard contains risky text", lambda: copied("clipboard") == risky)
        key("Control_L", "v")
        until("unsafe paste prompt opened", lambda: backdrop() != undimmed)
        paste_fill = dialog_fill()
        assert paste_fill != backdrop()
        assert received.read_bytes() == expected
        key("Return")
        until("default Cancel closed the paste prompt", lambda: backdrop() == undimmed)
        assert received.read_bytes() == expected

        external_clip(external.encode(), "UTF8_STRING")
        until("safe clipboard restored", lambda: copied("clipboard") == external)
        key("Control_L", "v")
        expect_paste(external)
        print("PASS risky paste canceled and paste shortcut worked again", flush=True)

        click(90, 145)
        until("clipboard query source focus", lambda: focused() == source)
        undimmed = backdrop()
        receipt = directory / "clipboard-query-response"
        send(
            source,
            shlex.join([sys.executable, str(script), "--query", str(receipt)]) + "\n",
        )
        until("clipboard read permission dialog", lambda: backdrop() != undimmed)
        assert (
            dialog_fill() == paste_fill
        ), "clipboard dialog did not use the paste theme"
        key("Tab")
        key("Return")
        until("approved clipboard query reply", receipt.exists)
        assert (
            receipt.read_bytes()
            == b"\x1b]52;c;" + base64.b64encode(external.encode()) + b"\x1b\\"
        )
        print(
            "PASS Allow Once returns the focused program its clipboard reply",
            flush=True,
        )

    click(90, 118)
    until("image target shell focused", lambda: focused() == source)
    source_image = Image.new("RGB", (3, 2), "#3169d2")
    source_image.putpixel((1, 0), (25, 138, 39))
    png = io.BytesIO()
    source_image.save(png, format="PNG")
    external_clip(png.getvalue(), "image/png")
    until(
        "external PNG offered",
        lambda: x.get_selection_owner(x.intern_atom("CLIPBOARD")),
    )
    receipt = directory / "image-path"
    send(
        source,
        shlex.join([sys.executable, str(script), "--image-receipt", str(receipt)])
        + " ",
    )
    key("Control_L", "v")
    until(
        "uploaded filename pasted in the intended shell",
        lambda: "clipboard.png"
        in rex("capture", "-s", session, "-b", source, "--trim", "--unwrap"),
    )
    send(source, "\n")
    until(
        "shell opened pasted image", lambda: receipt.exists() and receipt.stat().st_size
    )
    path, size, pixels = json.loads(receipt.read_text())
    pasted = Path(path)
    version = json.loads(rex("api", "call", "server.version"))
    if version.get("api_revision", 0) >= 49:
        assert pasted == Path("clipboard.png"), pasted
    else:
        assert pasted.is_absolute() and pasted.name == "clipboard.png", pasted
        if remote:
            assert pasted.is_relative_to(directory / "state" / "uploads"), pasted
    assert (
        tuple(size) == source_image.size
        and bytes.fromhex(pixels) == source_image.tobytes()
    )
    print(
        "PASS clipboard image pasted as a shell-readable PNG with original pixels",
        flush=True,
    )
    if remote:
        return

    plain = directory / "unbracketed-paste"
    send(source, f"stty raw -echo && exec cat > {shlex.quote(str(plain))}\n")
    until("unbracketed terminal input recorder", plain.exists)
    multiline = "first\nsecond"
    external_clip(multiline.encode(), "UTF8_STRING")
    until("two lines on the clipboard", lambda: copied("clipboard") == multiline)
    confirm_multiline_paste(plain, b"", "Control_L", "Shift_L", "v")
    until("approved multiline paste", lambda: plain.read_bytes() == b"first\rsecond")
    print("PASS unbracketed multiline paste canceled, then approved once", flush=True)

    expected_raw = b"first\rsecond"
    undimmed = backdrop()
    for approve in (False, True):
        key("Control_L", "Shift_L", "v")
        until("paste warning still enabled", lambda: backdrop() != undimmed)
        key("Left")
        key("space")
        assert plain.read_bytes() == expected_raw
        if approve:
            key("Left")
            key("Return")
        else:
            key("Escape")
        until("checkbox prompt dismissed", lambda: backdrop() == undimmed)

    until(
        "checked Paste delivered once", lambda: plain.read_bytes() == expected_raw * 2
    )
    prefs = directory / "rexorz" / "preferences.json"
    setting = "client.setting.terminal.selection.warn_before_pasting"
    until(
        "paste opt-out saved",
        lambda: prefs.exists()
        and json.loads(prefs.read_text())["options"].get(setting) is False,
    )
    key("Control_L", "Shift_L", "v")
    until(
        "opted-out paste bypassed prompt",
        lambda: plain.read_bytes() == expected_raw * 3,
    )
    print("PASS only checked Paste disables subsequent warnings", flush=True)


if __name__ == "__main__":
    if sys.argv[1] == "--record":
        record_pastes(Path(sys.argv[2]))
    elif sys.argv[1] == "--image-receipt":
        receipt, image = map(Path, sys.argv[2:])
        with Image.open(image) as actual:
            receipt.write_text(
                json.dumps(
                    [str(image), actual.size, actual.convert("RGB").tobytes().hex()]
                )
            )
    elif sys.argv[1] == "--query":
        old = termios.tcgetattr(0)
        try:
            tty.setraw(0)
            os.write(1, b"\x1b]52;c;?\x07")
            response = bytearray()
            deadline = time.monotonic() + 8
            while not response.endswith(b"\x1b\\"):
                if not select.select(
                    [0], [], [], max(0.0, deadline - time.monotonic())
                )[0]:
                    break
                response.extend(os.read(0, 4096))
            Path(sys.argv[2]).write_bytes(response)
        finally:
            termios.tcsetattr(0, termios.TCSANOW, old)
    elif sys.argv[1] == "--osc":
        payload = base64.b64encode(sys.argv[2].encode() * int(sys.argv[4]))
        os.write(1, b"\x1b[?1049h")
        for part in (b"\x1b]", b"52;c;", payload[:3], payload[3:], b"\x1b", b"\\"):
            os.write(1, part)
            time.sleep(0.03)
        os.write(1, b"\x1b[?1049l")
        Path(sys.argv[3]).touch()
