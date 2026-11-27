"""Measure a fixed ANSI output burst from a real PTY through to the displayed frame."""

import json
import os
from pathlib import Path
import statistics
import sys
import time
import tty


START = (92, 108, 172)
FINISH = ((64, 178, 113), (195, 122, 68))
# Alternate two styles within each log line. Include scrolling and styled text
# while keeping the data and work identical on every trial and transport.
LINE = b"\x1b[36mINFO\x1b[0m compiled object " + b"0123456789abcdef" * 3 + b"\r\n"
CHUNK = LINE * 512
REPETITIONS = 128


def marker(color):
    rgb = ";".join(str(c) for c in color)
    sys.stdout.buffer.write(
        f"\x1b[0m\x1b[2J\x1b[H\x1b[48;2;{rgb}m".encode()
        + (b" " * 64 + b"\r\n") * 8
        + b"\x1b[0m"
    )
    sys.stdout.buffer.flush()


def terminal_probe():
    tty.setraw(0)
    marker(START)
    while key := os.read(0, 1):
        for _ in range(REPETITIONS):
            sys.stdout.buffer.write(CHUNK)
        marker(FINISH[key == b"b"])


def cpu_ticks(pid):
    # Process names can contain spaces. Field 3 starts after the closing ')'.
    fields = Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()
    return int(fields[11]) + int(fields[12])


def check_output_throughput(rex, session, display, key, until, *, desktop_pid=None):
    from Xlib import X

    root = display.screen().root
    rex(
        "window",
        "new",
        "-s",
        session,
        "--shell=none",
        "--",
        sys.executable,
        "-B",
        str(Path(__file__).resolve()),
        "--probe",
    )

    def pixel():
        return tuple(root.get_image(100, 127, 1, 1, X.ZPixmap, 0xFFFFFFFF).data[2::-1])

    until("bulk output tab ready", lambda: pixel() == START)
    cpu, elapsed = [], []
    for index in range(5):
        before = cpu_ticks(desktop_pid) if desktop_pid else None
        start = time.monotonic()
        key("ab"[index % 2])
        while pixel() != FINISH[index % 2]:
            if time.monotonic() - start > 45:
                raise AssertionError(
                    "Bulk PTY output did not reach the screen within 45 s"
                )
            time.sleep(0.002)
        elapsed.append(time.monotonic() - start)
        if before is not None:
            cpu.append((cpu_ticks(desktop_pid) - before) / os.sysconf("SC_CLK_TCK"))
    size = len(CHUNK) * REPETITIONS / (1024 * 1024)
    summary = f"bulk ANSI to visible frame: n={len(elapsed)} size={size:.3f} MiB median={statistics.median(elapsed) * 1000:.1f} ms"
    if cpu:
        summary += f" desktop CPU median={statistics.median(cpu) * 1000:.1f} ms"
    for name, samples in (
        ("bulk ANSI to visible frame", elapsed),
        ("bulk ANSI desktop CPU", cpu),
    ):
        if samples:
            print(
                "METRIC "
                + json.dumps(
                    {
                        "name": name,
                        "samples_ms": [round(value * 1000, 3) for value in samples],
                        "size_mib": size,
                    }
                ),
                flush=True,
            )
    print(summary, flush=True)


if __name__ == "__main__" and sys.argv[1:] == ["--probe"]:
    terminal_probe()
