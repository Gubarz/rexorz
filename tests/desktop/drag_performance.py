"""Measure pointer-to-painted-terminal position on the private X11 display."""

import json
import math
import os
from pathlib import Path
import signal
import statistics
import sys
import time


def paint_terminal(size_file):
    def draw():
        cols, rows = os.get_terminal_size(1)
        # Fill the screen explicitly, as a full-screen terminal program would.
        data = (
            "\x1b[?25l\x1b[48;2;52;180;79m"
            + "".join(f"\x1b[{y};1H" + " " * cols for y in range(1, rows + 1))
            + "\x1b[H"
        )
        os.write(1, data.encode())
        temporary = size_file.with_suffix(".tmp")
        temporary.write_text(f"{cols} {rows}")
        temporary.replace(size_file)

    signal.pthread_sigmask(signal.SIG_BLOCK, {signal.SIGWINCH})
    while True:
        draw()
        signal.sigwait({signal.SIGWINCH})


def check_drag_performance(rex, session, window, display, directory, until):
    from Xlib import X
    from Xlib.ext import xtest

    def view():
        state = json.loads(rex("api", "call", "-s", session, "session.view"))
        return next(
            w for w in state["windows"] if w["window_id"] == state["active_window_id"]
        )

    def current_layer(kind):
        return next(
            (layer for layer in view()["layers"] if layer["kind"] == kind), None
        )

    cols_file = directory / "actual-pty-size"
    cmd = [sys.executable, "-B", str(Path(__file__).resolve()), str(cols_file)]
    left_block = view()["focused_block_id"]
    result = rex(
        "split", "--json", "-s", session, "--split=right", "--shell=none", "--", *cmd
    )
    block = json.loads(result)["block_ids"][0]
    green = bytes((79, 180, 52))

    def edge():
        # XGetImage reads the native window after composition. Track the first
        # green terminal cell across a scanline shared by the tile and floater.
        line = window.get_image(0, 225, 930, 1, X.ZPixmap, 0xFFFFFFFF).data
        index = line.find(green)
        return index // 4 if index >= 0 and index % 4 == 0 else None

    def pty():
        if not cols_file.exists():
            return None
        return tuple(map(int, cols_file.read_text().split()))

    def check_pty():
        size = json.loads(
            rex(
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.terminal.size",
                json.dumps({"block_id": block, "args": {}}),
            )
        )
        actual = pty()
        return actual if actual == (size["columns"], size["rows"]) else None

    def settled_pty(description, matches):
        previous = None
        changed_at = time.monotonic()

        def check():
            nonlocal previous, changed_at
            size = check_pty()
            if size != previous:
                previous, changed_at = size, time.monotonic()
            if size and matches(size) and time.monotonic() - changed_at >= 0.5:
                return size

        return until(description, check)

    # Each 2 px increment represents 8.33 ms. Reverse twice and finish 106
    # pixels from the initial position. Use the same path on both layouts.
    path = [64 + i * 2 for i in range(28)] + [120 - i * 2 for i in range(68)]
    path += [-16 + i * 2 for i in range(62)]

    def move(point, y):
        xtest.fake_input(display, X.MotionNotify, x=point, y=y)
        display.sync()

    def drag(label, origin, y, before, after):
        base = edge()
        assert base is not None
        move(origin, y)
        xtest.fake_input(display, X.ButtonPress, 1)
        display.sync()
        time.sleep(0.04)
        latencies = []
        sizes_while_held = set()
        missed = 0
        try:
            for delta in (44, -32, 80, 16, 110, 42, -25, 64):
                began = time.monotonic()
                move(origin + delta, y)
                while True:
                    observed = edge()
                    if observed is not None and abs(observed - (base + delta)) <= 3:
                        latencies.append((time.monotonic() - began) * 1000)
                        break
                    if time.monotonic() - began > 0.45:
                        missed += 1
                        break
                    time.sleep(0.001)
                time.sleep(0.045)
                sizes_while_held.add(pty())

            start = time.monotonic()
            errors, visible = [], set()
            for i, delta in enumerate(path):
                time.sleep(max(0, start + i / 120 - time.monotonic()))
                move(origin + delta, y)
                observed = edge()
                if observed is not None:
                    visible.add(observed)
                    errors.append(abs(observed - base - delta))
        finally:
            xtest.fake_input(display, X.ButtonRelease, 1)
            display.sync()

        summary = dict(
            gesture=label,
            matched_steps=len(latencies),
            missed_steps=missed,
            median_step_ms=round(statistics.median(latencies), 1)
            if latencies
            else None,
            max_step_ms=round(max(latencies), 1) if latencies else None,
            distinct_visible_edges=len(visible),
            sampled_positions=len(errors),
            median_tracking_error_px=statistics.median(errors) if errors else None,
            p95_tracking_error_px=sorted(errors)[int(len(errors) * 0.95)]
            if errors
            else None,
            initial_edge=base,
            expected_final_edge=base + delta,
            pty_sizes_while_held=sorted(sizes_while_held),
        )
        print("drag", json.dumps(summary), flush=True)
        assert missed == 0 and len(errors) > len(path) * 0.9, summary
        if label == "split":
            assert len(sizes_while_held) > 1, summary
        else:
            assert len(sizes_while_held) == 1, summary
        geometry = until("final server geometry", lambda: after(delta))

        def final_edge():
            observed = edge()
            return observed is not None and abs(observed - base - delta) <= 3

        until("final painted terminal position", final_edge)
        # Keep reading pixels while delayed acknowledgements arrive. A single
        # correct frame followed by a jump back to an earlier ratio is a failure.
        for _ in range(50):
            time.sleep(0.005)
            assert final_edge(), f"{label}: final edge {edge()} expected {base + delta}"
        print("server_geometry", label, before, geometry, flush=True)
        return summary

    until("right-hand terminal painted", lambda: (edge() or 0) > 450)
    time.sleep(0.4)
    original = settled_pty("tiled PTY size", lambda size: True)
    ratio = current_layer("tiled")["layout"]["split"]["ratio"]

    def new_ratio(delta):
        current = current_layer("tiled")["layout"]["split"]["ratio"]
        return current if abs(current - ratio - delta / 922) < 0.001 else None

    # Calibrate the exact cell count at the destination without a mouse drag.
    # This also works with different font metrics and catches a lost last
    # SIGWINCH even when both the Rex size API and the live PTY agree.
    initial_edge = edge()

    def set_ratio(value, expected_edge):
        rex(
            "api",
            "call",
            "-s",
            session,
            "session.resize_pane",
            json.dumps(
                {
                    "direction": "horizontal",
                    "before_block_id": left_block,
                    "after_block_id": block,
                    "ratio": value,
                }
            ),
        )
        until(
            "calibration pane position", lambda: abs((edge() or 0) - expected_edge) <= 2
        )

    set_ratio(ratio + path[-1] / 922, initial_edge + path[-1])
    reference = settled_pty(
        "reference PTY at destination", lambda size: size[0] < original[0]
    )
    set_ratio(ratio, initial_edge)
    settled_pty("restored PTY before drag", lambda size: size == original)
    split = drag("split", 465, 300, ratio, new_ratio)
    settled_pty(
        f"final PTY at calibrated size {reference}", lambda size: size == reference
    )
    print("split_pty", original, reference, flush=True)
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.float_block",
        json.dumps({"block_id": block, "bounds": [0.1, 0.1, 0.6, 0.5]}),
    )
    floating = until("floating layer", lambda: current_layer("floating"))
    initial = floating["bounds"]
    until("floating terminal painted", lambda: 70 < (edge() or 0) < 180)
    time.sleep(0.4)
    original = until("floating PTY size", check_pty)

    def new_float(delta):
        current = current_layer("floating")["bounds"]
        correct_x = abs(current[0] - initial[0] - delta / 922) < 0.001
        same_dimensions = all(
            math.isclose(a, b, abs_tol=1e-6)
            for a, b in zip(current[1:], initial[1:], strict=True)
        )
        return current if correct_x and same_dimensions else None

    title = (round(4 + 922 * initial[0] + 60), round(42 + 564 * initial[1] + 17))
    floating = drag("float", *title, initial, new_float)
    settled_pty("unchanged floating PTY size", lambda size: size == original)
    # This opt-in Xvfb benchmark allows 100 ms of occasional scheduling delay.
    # The original round-trip-plus-animation path consistently exceeded it.
    for result in (split, floating):
        assert (
            result["median_step_ms"] < 100 and result["p95_tracking_error_px"] <= 24
        ), result


if __name__ == "__main__":
    paint_terminal(Path(sys.argv[1]))
