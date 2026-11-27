"""Read presented X11 pixels while a real full-screen PTY changes layout."""

import os
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import signal
import sys
import time


def fill_terminal(color, sizes_file):
    signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGWINCH})
    os.write(1, b"\x1b[?1049h\x1b[?25l")
    with open(sizes_file, "a", buffering=1) as sizes:
        while True:
            size = os.get_terminal_size(1)
            sizes.write(f"{size.columns}x{size.lines}\n")
            os.write(1, b"\x1b[H\x1b[48;2;" + color.encode("ascii") + b"m\x1b[2J")
            signal.sigwait({signal.SIGWINCH})


def check_layout_frames(w, *, check_idle=False):
    from Xlib import X, display
    from Xlib.ext import xtest

    prefix = "client.setting.interface."
    w.action(prefix + "animation.style", value="natural")
    w.action(prefix + "active_panes.fade", value="off")
    w.action(prefix + "pane_padding.color", value="automatic")
    old = w.block()
    script = str(Path(__file__).resolve())
    left_sizes = w.directory / "painted-left-sizes"
    right_sizes = w.directory / "painted-right-sizes"
    args = (sys.executable, "-B", script)
    w.rex(
        "window",
        "new",
        "-s",
        w.session,
        "Resize Test",
        "--shell=none",
        "--",
        *args,
        "35;161;115",
        str(left_sizes),
    )
    original = w.until("new tab focused", lambda: (block := w.block()) != old and block)

    markers = {bytes((115, 161, 35)): "left", bytes((95, 77, 203)): "right"}

    def sample():
        image = w.window.get_image(0, 240, 930, 1, X.ZPixmap, 0xFFFFFFFF).data
        return tuple(markers.get(image[x * 4 : x * 4 + 3]) for x in (100, 900))

    both = ("left", "right")
    zoomed = ("left", "left")
    w.until("first full-screen terminal painted", lambda: sample() == zoomed)

    def pty_sizes():
        return left_sizes.read_text().splitlines()

    full_size = w.until(
        "the PTY reached the full window width",
        lambda: next(
            (size for size in reversed(pty_sizes()) if int(size.split("x")[0]) > 90),
            None,
        ),
    )

    def presented_frames(action, final):
        frames = [sample()]
        deadline = time.monotonic() + 4
        stable_since = time.monotonic()
        with ThreadPoolExecutor(max_workers=1) as pool:
            operation = pool.submit(action)
            while time.monotonic() < deadline:
                frame = sample()
                if frame != frames[-1]:
                    frames.append(frame)
                    stable_since = time.monotonic()
                if (
                    operation.done()
                    and frame == final
                    and time.monotonic() - stable_since >= 0.1
                ):
                    break
                time.sleep(0.002)
            operation.result()
        assert frames[-1] == final, frames
        return frames

    def requests(kind="pane"):
        return sum(
            line.startswith(f"rexorz-animation {kind} ")
            for line in (w.directory / "desktop.log").read_text().splitlines()
        )

    def check_motion(kind, action):
        before = requests(kind)
        action()
        w.until(
            f"{kind} animation requested intermediate frames",
            lambda: requests(kind) > before + 2,
        )
        time.sleep(0.34)
        settled = requests(kind)
        time.sleep(0.14)
        assert requests(kind) == settled

    try:
        split = presented_frames(
            lambda: w.rex(
                "split",
                "-s",
                w.session,
                "--split=right",
                "--shell=none",
                "--",
                *args,
                "203;77;95",
                str(right_sizes),
            ),
            both,
        )
        assert all(left == "left" for left, _ in split), split
        assert both not in split[:-1], split
        w.until("split resized the original PTY", lambda: pty_sizes()[-1] != full_size)
        w.focus(original)
        split_size = pty_sizes()[-1]
        offset = len(pty_sizes())
        before = requests() if check_idle else 0
        assert presented_frames(lambda: w.action("pane.zoom"), zoomed) == [both, zoomed]
        w.until(
            "zoom resized the original PTY once",
            lambda: pty_sizes()[offset:] == [full_size],
        )
        if check_idle:
            time.sleep(0.35)
        restored = presented_frames(lambda: w.action("pane.zoom"), both)
        assert restored[0] == zoomed and restored[-1] == both, restored
        w.until(
            "restore resized the original PTY once",
            lambda: pty_sizes()[offset:] == [full_size, split_size],
        )
        if check_idle:
            motions = requests()
            assert motions - before >= 4, (before, motions)
            time.sleep(0.35)
            assert requests() == motions
            w.action(prefix + "animation.style", value="off")
            assert presented_frames(lambda: w.action("pane.zoom"), zoomed) == [
                both,
                zoomed,
            ]
            assert presented_frames(lambda: w.action("pane.zoom"), both) == [
                zoomed,
                both,
            ]
            assert requests() == motions
            w.action(prefix + "animation.style", value="natural")
            print(
                "PASS pane motion issues one PTY resize, stops idle RAFs, and snaps when disabled",
                flush=True,
            )

        def drag():
            seat = display.Display()
            try:
                xtest.fake_input(seat, X.MotionNotify, x=465, y=265)
                xtest.fake_input(seat, X.ButtonPress, 1)
                seat.sync()
                time.sleep(0.03)
                try:
                    for x in range(457, 344, -8):
                        xtest.fake_input(seat, X.MotionNotify, x=x, y=265)
                        seat.sync()
                        time.sleep(0.012)
                finally:
                    xtest.fake_input(seat, X.ButtonRelease, 1)
                    seat.sync()
            finally:
                seat.close()

        assert presented_frames(drag, both) == [both]

        def resized():
            tiled = next(
                layer for layer in w.view()["layers"] if layer["kind"] == "tiled"
            )
            return tiled["layout"]["split"]["ratio"] < 0.45

        w.until("the dragged divider reached the server", resized)
        if check_idle:
            check_motion("pane", lambda: w.action("pane.new_floating"))
            check_motion("pane", lambda: w.action("pane.minimize_floating"))
            check_motion("pane", lambda: w.action("pane.minimize_floating"))
            check_motion("tab", lambda: w.action("client.tab.goto", index=1))
            check_motion("tab", lambda: w.action("client.tab.goto", index=2))
            w.action("client.sidebar.toggle")
            time.sleep(0.35)
            check_motion("tab", lambda: w.action("client.tab.goto", index=1))
            check_motion("tab", lambda: w.action("client.tab.goto", index=2))
            w.action("client.sidebar.toggle")
            time.sleep(0.35)
            w.action("client.tab_style.toggle")
            w.until(
                "vertical tabs selected",
                lambda: w.prefs().get("toolbar_layout") == "left",
            )
            time.sleep(0.35)
            check_motion("tab", lambda: w.action("client.tab.goto", index=1))
            check_motion("tab", lambda: w.action("client.tab.goto", index=2))
            w.action("client.tab_style.toggle")
            w.until(
                "horizontal tabs restored",
                lambda: w.prefs().get("toolbar_layout") == "top",
            )
            print(
                "PASS float open, minimize, restore and both tab indicators settle",
                flush=True,
            )
        print(
            "PASS split, zoom, restore and drag preserve presented terminal pixels",
            flush=True,
        )
    finally:
        w.action("client.tab.close")
        w.until("returned to original tab", lambda: w.block() == old)
        w.action(prefix + "animation.style", value="snappy")
        w.action(prefix + "active_panes.fade", value="both")


if __name__ == "__main__":
    fill_terminal(*sys.argv[1:])
