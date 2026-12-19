"""Check for blank frames across tab switches and report key-to-screen latency on X11."""

import json
import os
import shlex
from pathlib import Path
import statistics
import sys
import time
import tty

from Xlib import X
from Xlib.ext import xtest


COLORS = ((108, 46, 151), (48, 137, 81), (207, 110, 23), (52, 142, 210), (188, 97, 159))
FLOOD_COLORS = ((171, 42, 73), (66, 101, 153))
BURST = "0123456789" * 2


def terminal_probe(tab):
    tty.setraw(0)
    # Leave enough history for a reattached stream to replay multiple chunks.
    history = "".join(
        f"scrollback line {line:04} {'x' * 60}\r\n" for line in range(1600)
    )
    sys.stdout.write(history + "\x1b[?25l")
    while True:
        rgb = ";".join(str(value) for value in COLORS[tab])
        sys.stdout.write(
            "\x1b[H\x1b[48;2;" + rgb + "m" + (" " * 32 + "\r\n") * 8 + "\x1b[0m"
        )
        sys.stdout.flush()
        character = os.read(0, 1)
        if character == b"a":
            tab = 2
        elif character == b"b":
            tab = 3
        elif character == b"0":
            received = character
            while len(received) < len(BURST):
                chunk = os.read(0, len(BURST) - len(received))
                if not chunk:
                    return
                received += chunk
            assert received.decode() == BURST, received
            tab = 4
        elif not character:
            return


def flood_probe():
    """Emit about 4,000 scrolling log lines/sec on an independently attached PTY."""
    tty.setraw(0)
    sys.stdout.write("\x1b[?25l")
    batch = 0
    while True:
        color = FLOOD_COLORS[batch // 12 % 2]
        bar = "\x1b[48;2;%d;%d;%dm              \x1b[0m" % color
        out = "".join(
            f"{bar}log {batch * 40 + line:08d} build\r\n" for line in range(40)
        )
        sys.stdout.write(out)
        sys.stdout.flush()
        batch += 1
        time.sleep(0.01)


def check_responsiveness(rex, session, display, key, until, *, extended, desktop_pid):
    from PIL import ImageGrab
    from tab_controls import plus_position

    root = display.screen().root
    script = str(Path(__file__).resolve())
    command = (sys.executable, "-B", script)
    rex("send", "-s", session, "exec " + shlex.join([*command, "0"]) + "\n")

    def toolbar_end():
        image = ImageGrab.grab(
            (0, 0, display.screen().width_in_pixels, 42),
            xdisplay=display.get_display_name(),
        )
        return plus_position(image.convert("L"))

    def screen_color(x=100):
        # Xvfb's 24-bit visual has BGRX pixels. Sampling through the X server
        # observes the presented frame, including PTY traffic and GPUI painting.
        pixel = root.get_image(x, 127, 1, 1, X.ZPixmap, 0xFFFFFFFF).data
        return tuple(pixel[2::-1])

    def measure(action, old_color, target):
        start = time.monotonic()
        action()
        unexpected = set()
        while time.monotonic() < start + 5:
            color = screen_color()
            if color == target:
                return (time.monotonic() - start) * 1000, unexpected
            if color != old_color:
                unexpected.add(color)
            time.sleep(0.001)
        raise AssertionError(
            f"timed out switching marker from {old_color} to {target}: {unexpected}"
        )

    def report(kind, samples):
        if extended:
            print(
                "METRIC "
                + json.dumps(
                    {"name": kind, "samples_ms": [round(s, 3) for s in samples]}
                ),
                flush=True,
            )
        samples = sorted(samples)
        print(
            f"{kind}: n={len(samples)} median={statistics.median(samples):.1f} ms "
            f"p95={samples[(len(samples) * 95 + 99) // 100 - 1]:.1f} ms",
            flush=True,
        )

    until("first tab displayed", lambda: screen_color() == COLORS[0])
    one = until("first tab in the toolbar", toolbar_end)
    rex(
        "window",
        "new",
        "-s",
        session,
        "Bravo",
        "--focus=false",
        "--shell=none",
        "--",
        *command,
        "1",
    )
    # On SSH the server can acknowledge creation before the client sees the tab.
    until("second tab in the toolbar", lambda: (toolbar_end() or 0) > one + 35)

    # Prime both tabs. Only revisits have a previous frame to keep.
    def switch_tab():
        key("Control_L", "Tab")

    measure(switch_tab, COLORS[0], COLORS[1])
    measure(switch_tab, COLORS[1], COLORS[0])
    flashes = []
    changes = []
    for index in range(20):
        time.sleep(0.040 + (index * 7 % 17) / 1000)
        duration, intermediate = measure(
            switch_tab, COLORS[index % 2], COLORS[(index + 1) % 2]
        )
        changes.append(duration)
        if intermediate:
            flashes.append((index, intermediate))
    report("warm tab switch", changes)
    print(
        f"tab switches with an intermediate frame: {len(flashes)}/{len(changes)}",
        flush=True,
    )

    last_color = COLORS[0]
    echoes = []
    for index in range(30):
        time.sleep(0.025 + (index * 7 % 17) / 1000)
        next_color = COLORS[2 + index % 2]
        duration, intermediate = measure(
            lambda index=index: key("ab"[index % 2]), last_color, next_color
        )
        assert not intermediate, f"terminal disappeared while typing: {intermediate}"
        echoes.append(duration)
        last_color = next_color
    report("key to visible PTY response", echoes)
    print(f"first key after rapid tab switching: {echoes[0]:.1f} ms", flush=True)
    # Spot a backlog of obsolete focus requests. Allow for a slow compositor
    # and the normal network time of a key on this connection.
    assert echoes[0] < max(500, 5 * statistics.median(echoes[1:])), echoes

    def type_burst():
        for character in BURST:
            key(character)

    duration, intermediate = measure(type_burst, last_color, COLORS[4])
    assert not intermediate, intermediate
    print(
        f"{len(BURST)}-character ordered typing burst to screen: {duration:.1f} ms",
        flush=True,
    )

    # A user can start typing into a warm tab before the server confirms focus.
    # Confirm the new tab received the key and the original tab kept its marker.
    switch_tab()
    key("a")
    until(
        "immediate key reached the newly selected terminal",
        lambda: screen_color() == COLORS[2],
    )
    measure(switch_tab, COLORS[2], COLORS[4])
    assert not flashes, f"blank or partially replayed warm tabs: {flashes}"

    if extended:
        # Keep the renderer and transport busy with a second visible terminal
        # while measuring a complete key -> foreground PTY -> displayed result.
        flood = json.loads(
            rex(
                "split",
                "-s",
                session,
                "--split=right",
                "--focus=false",
                "--json",
                "--shell=none",
                "--",
                *command,
                "flood",
            )
        )["block_ids"][0]

        def flood_band():
            # Inactive panes may be faded by the theme. The two paint colors
            # remain identifiable by their red/blue separation.
            red, _, blue = screen_color(520)
            if red > blue + 45:
                return "red"
            if blue > red + 45:
                return "blue"
            return None

        try:
            until("red log lines painted in the split", lambda: flood_band() == "red")
            until("blue log lines painted in the split", lambda: flood_band() == "blue")
            xtest.fake_input(display, X.MotionNotify, x=100, y=110)
            xtest.fake_input(display, X.ButtonPress, 1)
            xtest.fake_input(display, X.ButtonRelease, 1)
            display.sync()
            key("a")
            until("input pane ready after resize", lambda: screen_color() == COLORS[2])
            loaded = []
            seen = set()
            old = COLORS[2]
            for index in range(30):
                time.sleep(0.025 + (index * 7 % 17) / 1000)
                target = COLORS[3 - index % 2]
                duration, intermediate = measure(
                    lambda index=index: key("ba"[index % 2]), old, target
                )
                assert (
                    not intermediate
                ), f"input pane disappeared beside scrolling output: {intermediate}"
                loaded.append(duration)
                seen.add(flood_band())
                old = target
            assert seen.issuperset(
                {"red", "blue"}
            ), f"busy sibling did not visibly advance: {seen}"
            report("key to visible PTY response with scrolling sibling", loaded)
            duration, intermediate = measure(type_burst, old, COLORS[4])
            assert not intermediate, intermediate
            print(
                f"{len(BURST)}-character ordered typing burst with scrolling sibling: {duration:.1f} ms",
                flush=True,
            )
        finally:
            rex("block", "close", "-s", session, flood)
        from output_throughput import check_output_throughput

        check_output_throughput(
            rex, session, display, key, until, desktop_pid=desktop_pid
        )


if __name__ == "__main__":
    if sys.argv[1] == "flood":
        flood_probe()
    else:
        terminal_probe(int(sys.argv[1]))
