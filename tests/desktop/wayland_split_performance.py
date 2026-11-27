"""Measure Wayland CPU and presented frames with one active and seven static PTYs."""

from collections import Counter
import json
import os
from pathlib import Path
from queue import Empty
import signal
import subprocess
import sys
import time

COLORS = (
    "964762",
    "785394",
    "5368a2",
    "3c8396",
    "528972",
    "818250",
    "9f724d",
    "916951",
)
FRAMES = 180
FPS = 45


def terminal(index, root):
    background = ";".join(map(str, bytes.fromhex(COLORS[index])))

    def draw(*_):
        cols, rows = os.get_terminal_size(1)
        lines = [f"\x1b[?25l\x1b[2J\x1b[48;2;{background}m"]
        for row in range(1, rows + 1):
            lines.append(f"\x1b[{row};1H")
            if row <= 2:
                lines.append(" " * cols)
                continue
            fg = ("248;237;227", "193;230;211", "245;205;150")[row % 3]
            label = f"pane {index} row {row:02}".ljust(16)
            repeats = max(0, (cols - len(label) - 1) // 8)
            lines.extend(
                (
                    f"\x1b[1;38;2;{fg}m{label}\x1b[22m",
                    " Δ界🍉⠿  " * repeats,
                    " " * max(0, cols - len(label) - repeats * 8 - 1),
                )
            )
        os.write(1, ("".join(lines) + "\x1b[0m\x1b[1;1H").encode())

    signal.signal(signal.SIGWINCH, draw)
    draw()
    if index == 0:
        while not (root / "start-output").exists():
            time.sleep(0.01)
        start = time.monotonic() + 0.05
        for frame in range(FRAMES):
            time.sleep(max(0, start + frame / FPS - time.monotonic()))
            # The native probe samples the first pane's third row.
            band = " " * min(18, os.get_terminal_size(1).columns)
            os.write(
                1,
                (
                    f"\x1b[1;1H\x1b[48;2;211;30;{20 + frame}m{band}\x1b[3;1H{band}"
                    f"\x1b[2;1H\x1b[48;2;{background}m\x1b[38;2;245;245;245mFRAME{frame:06}\x1b[0m"
                ).encode(),
            )
    while True:
        signal.pause()


def create_session(rex, root):
    cmd = ["--shell=none", "--", sys.executable, "-B", __file__]
    session = json.loads(
        rex("new", "--json", "--window", "Eight panes", *cmd, "0", root)
    )["session_id"]
    view = json.loads(rex("api", "call", "-s", session, "session.view"))
    blocks = [view["windows"][0]["focused_block_id"]]
    # Split each half of the tab into four equal columns.
    for anchor, direction in [
        (0, "below"),
        (0, "right"),
        (1, "right"),
        (0, "right"),
        (1, "right"),
        (2, "right"),
        (3, "right"),
    ]:
        result = rex(
            "split",
            "--json",
            "-s",
            session,
            f"--split={direction}",
            "-b",
            blocks[anchor],
            "--focus=false",
            *cmd,
            str(len(blocks)),
            root,
        )
        blocks.append(json.loads(result)["block_ids"][0])
    return session


def all_panes_visible(env):
    snapshot = subprocess.check_output(["grim", "-t", "ppm", "-"], env=env, timeout=4)
    magic, size, depth, image = snapshot.split(b"\n", 3)
    assert (magic, size, depth) == (b"P6", b"1024 768", b"255")
    # Inactive panes blend their background with the theme's gray surface.
    # Fit that blend in RGB space so light and dark themes both work.
    for tile, index in enumerate((0, 4, 2, 6, 1, 5, 3, 7)):
        left, top = (tile % 4) * 256, (tile // 4) * 384
        pixels = Counter()
        for y in range(top + 100, top + 355, 8):
            for x in range(left + 30, left + 230, 8):
                offset = (1024 * y + x) * 3
                pixels[image[offset : offset + 3]] += 1
        actual, count = pixels.most_common(1)[0]
        expected = bytes.fromhex(COLORS[index])
        scale = (max(actual) - min(actual)) / (max(expected) - min(expected))
        gray = (sum(actual) - scale * sum(expected)) / 3
        if (
            count < 250
            or not 0.55 < scale < 1.05
            or any(
                abs(channel - (scale * target + gray)) > 8
                for channel, target in zip(actual, expected, strict=True)
            )
        ):
            return False
    return True


def measure(rex, session, root, env, pid, events):
    from wayland_performance import wait_for

    wait_for(lambda: all_panes_visible(env), "eight distinct pane backgrounds")
    time.sleep(0.4)

    def cpu():
        proc = Path(f"/proc/{pid}")
        ticks = (proc / "stat").read_text().rsplit(")", 1)[1].split()
        main = (
            int((proc / "task" / str(pid) / "schedstat").read_text().split()[0]) / 1e9
        )
        process = (int(ticks[11]) + int(ticks[12])) / os.sysconf("SC_CLK_TCK")
        return main, process

    main, process = cpu()
    start = time.monotonic()
    (root / "start-output").touch()
    shown = set()
    deadline = start + FRAMES / FPS + 4
    while FRAMES - 1 not in shown:
        try:
            event = events.get(timeout=max(0, deadline - time.monotonic()))
        except Empty:
            raise TimeoutError(f"Only {len(shown)} active frames visible") from None
        if not event:
            raise RuntimeError("Wayland probe closed")
        if event[0] == "P":
            red, green, blue = bytes.fromhex(event[3])
            if (red, green) == (211, 30) and 0 <= blue - 20 < FRAMES:
                shown.add(blue - 20)
        if time.monotonic() >= deadline:
            raise TimeoutError("Final active frame never appeared")
    end_main, end_process = cpu()
    elapsed = time.monotonic() - start
    assert f"FRAME{FRAMES - 1:06}" in rex("capture", "--trim", "-s", session)
    assert all_panes_visible(env), "A pane disappeared during the output workload"
    print(
        "eight_panes",
        json.dumps(
            dict(
                updated_frames=FRAMES,
                presented_frames=len(shown),
                elapsed_sec=round(elapsed, 3),
                main_cpu_ms=round((end_main - main) * 1000, 2),
                process_cpu_ms=round((end_process - process) * 1000, 2),
            )
        ),
    )


if __name__ == "__main__":
    terminal(int(sys.argv[1]), Path(sys.argv[2]))
