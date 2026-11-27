r"""Measure input to composited pixels using a private hardware-rendered Wayland output.

    python3 tests/desktop/wayland_performance.py target/release/rexorz \
        --icd /usr/share/vulkan/icd.d/radeon_icd.x86_64.json --device /dev/dri/renderD128 \
        --screencopy /path/to/wlr-screencopy-unstable-v1.xml \
        --keyboard /path/to/virtual-keyboard-unstable-v1.xml

Requires the installed Rex CLI, Sway and swaymsg, Python Xlib for the shared
terminal fixture, a readable GPU render node and a hardware Vulkan ICD.
Builds a tiny compositor probe with cc, wayland-scanner and development files
for wayland-client and xkbcommon. Protocol definitions are available from
swaywm/wlr-protocols (unstable/) and swaywm/wlroots (protocol/), respectively.
Pass --panes for the eight-pane rendering and CPU workload (also requires grim).
Pass --ssh-30ms to connect through private OpenSSH over a delayed loopback.
This mode needs sshd, ip, tc, ping, Linux user namespaces, Python dbus and PyGObject.
The harness starts a private D-Bus daemon. Sway uses the headless backend
and a 1024×768 virtual output at 60 Hz. Rex uses native Wayland. The persistent
probe timestamps a key immediately before submitting it and samples a strip
of composited output through wlr-screencopy. It does not measure monitor scanout.
"""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
from queue import Empty, Queue
import random
import signal
import statistics
import subprocess
import sys
import tempfile
from threading import Thread
import time
import tty

from harness import stop, until
from responsiveness import COLORS

HERE = Path(__file__).resolve().parent


BURST = b"abbaababbabaaabbbbaa"


def terminal_program(index, trace=None):
    tty.setraw(0)
    history = "".join(
        f"scrollback line {i:04} " + "x" * 60 + "\r\n" for i in range(1600)
    )
    os.write(1, history.encode() + b"\x1b[?1049h\x1b[?25l")

    def draw(*_):
        rgb = ";".join(map(str, COLORS[index]))
        os.write(
            1,
            (
                "\x1b[H\x1b[48;2;" + rgb + "m" + (" " * 32 + "\r\n") * 8 + "\x1b[0m"
            ).encode(),
        )

    # A newly attached pane can resize after first paint. Redraw the same
    # marker at the same logical position when its dimensions change.
    signal.signal(signal.SIGWINCH, draw)
    draw()
    received = bytearray()
    while key := os.read(0, 1):
        if trace is not None:
            received.extend(key)
            if received.endswith(BURST):
                trace.write_bytes(received)
        if key in (b"a", b"b"):
            index = 2 if key == b"a" else 3
        draw()


def build_probe(root, args):
    sources = []
    for xml, stem in (
        (args.screencopy, "screencopy"),
        (args.keyboard, "virtual-keyboard-unstable-v1"),
    ):
        subprocess.run(
            ["wayland-scanner", "client-header", xml, root / (stem + ".h")], check=True
        )
        source = root / (stem + ".c")
        subprocess.run(["wayland-scanner", "private-code", xml, source], check=True)
        sources.append(source)
    flags = subprocess.check_output(
        ["pkg-config", "--cflags", "--libs", "wayland-client", "xkbcommon"], text=True
    ).split()
    probe = root / "wayland-probe"
    subprocess.run(
        [
            "cc",
            "-O2",
            "-I",
            root,
            HERE / "wayland_performance.c",
            *sources,
            *flags,
            "-o",
            probe,
        ],
        check=True,
    )
    return probe


def wait_for(get_value, desc):
    return until(desc, get_value, interval=0.025, error=TimeoutError)


def windows(node):
    yield node
    for child in node.get("nodes", []) + node.get("floating_nodes", []):
        yield from windows(child)


def run_wayland_performance(root, stack, args):
    device = args.device.resolve(strict=True)
    # Each benchmark supplies only its own sockets. Keep Vulkan's driver
    # selection identical for the server-side client and child processes.
    env = {
        k: os.environ[k]
        for k in (
            "PATH",
            "LANG",
            "LD_LIBRARY_PATH",
            "XDG_DATA_DIRS",
        )
        if k in os.environ
    }
    env.update(
        HOME=str(root),
        XDG_RUNTIME_DIR=str(root),
        XDG_CONFIG_HOME=str(root),
        XDG_CACHE_HOME=str(root),
        XDG_STATE_HOME=str(root),
        REX_RUNTIME_DIR=str(root),
        SHELL="/bin/sh",
        WLR_BACKENDS="headless",
        WLR_HEADLESS_OUTPUTS="1",
        WLR_RENDERER="gles2",
        WLR_RENDER_DRM_DEVICE=str(device),
        WLR_LIBINPUT_NO_DEVICES="1",
        VK_DRIVER_FILES=str(args.icd.resolve(strict=True)),
    )

    def spawn(argv, name):
        log = stack.enter_context((root / (name + ".log")).open("w"))
        proc = subprocess.Popen(argv, env=env, stdout=log, stderr=log)
        stack.callback(stop, proc)
        return proc

    bus = root / "bus"
    env["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={bus}"
    spawn(
        ["dbus-daemon", "--session", "--nofork", f"--address=unix:path={bus}"], "dbus"
    )
    wait_for(bus.exists, "private D-Bus socket")
    probe_bin = build_probe(root, args)
    cfg = root / "sway.conf"
    cfg.write_text(
        "xwayland disable\nseat seat0 fallback true\noutput * mode 1024x768@60Hz\ndefault_border none\n"
    )
    spawn(["sway", "-c", cfg], "sway")
    env["WAYLAND_DISPLAY"] = wait_for(
        lambda: next((p.name for p in root.glob("wayland-*") if p.is_socket()), None),
        "private Wayland socket",
    )
    env["SWAYSOCK"] = str(
        wait_for(lambda: next(root.glob("sway-ipc*"), None), "private Sway IPC")
    )

    def sway(query):
        return json.loads(
            subprocess.check_output(["swaymsg", "-r", "-t", query], env=env, timeout=4)
        )

    trace = root / "received-keys"

    def setup_session(rex):
        if args.panes:
            from wayland_split_performance import create_session

            return create_session(rex, root)
        term = ["--shell=none", "--", sys.executable, "-B", __file__, "--pty"]
        session = json.loads(
            rex("new", "--json", "--window", "Alpha", *term, "0", trace)
        )["session_id"]
        rex("window", "new", "-s", session, "Bravo", "--focus=false", *term, "1", trace)
        return session

    if args.ssh_30ms:
        from ssh_forward import start_ssh_desktop

        rex, session, app, _ = start_ssh_desktop(
            args.binary.resolve(),
            root,
            stack,
            env,
            lambda desc, fn: wait_for(fn, desc),
            stop,
            sys.exit,
            setup_session=setup_session,
        )
        assert "Accepted publickey" in (root / "sshd.log").read_text()
    else:
        socket = root / "server.sock"
        lua = root / "init.lua"
        lua.touch()
        spawn(
            [
                "rex",
                "server",
                "run",
                "--restore=false",
                "--listen",
                socket,
                "--state-dir",
                root / "state",
                "--config",
                lua,
            ],
            "server",
        )
        wait_for(socket.exists, "private Rex socket")

        def rex(*cmd):
            return subprocess.check_output(
                ["rex", "--autostart=false", "-S", socket, *cmd],
                env=env,
                text=True,
                timeout=8,
            )

        session = setup_session(rex)
        app = spawn(
            [args.binary.resolve(), "--socket", socket, "--session", session], "desktop"
        )
    view = wait_for(
        lambda: next(
            (n for n in windows(sway("get_tree")) if n.get("pid") == app.pid), None
        ),
        "Rex Wayland window",
    )
    assert view.get("shell") == "xdg_shell" and view["focused"], view
    device_fd = wait_for(
        lambda: next(
            (p for p in Path(f"/proc/{app.pid}/fd").glob("*") if p.resolve() == device),
            None,
        ),
        "Rex hardware render node",
    )
    device_info = (
        Path(f"/proc/{app.pid}/fdinfo/{device_fd.name}").read_text().splitlines()
    )
    mode = sway("get_outputs")[0]["current_mode"]
    assert (mode["width"], mode["height"], mode["refresh"]) == (1024, 768, 60000), mode
    print(
        "Rex uses",
        view["shell"],
        "on",
        device,
        [v for v in device_info if v.startswith(("drm-driver:", "drm-pdev:"))],
        mode,
    )

    probe = subprocess.Popen(
        [probe_bin],
        env=env,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
        bufsize=1,
    )
    stack.callback(stop, probe)
    events = Queue()

    def read_events():
        for line in probe.stdout:
            events.put(line.split())
        events.put(None)

    Thread(target=read_events, daemon=True).start()
    if args.panes:
        from wayland_split_performance import measure as measure_panes

        return measure_panes(rex, session, root, env, app.pid, events)

    # The first sampled pixel is in the input pane, the second in the future
    # output split. Ignore frames preceding the probe's key timestamp.
    right_pixels = set()

    def wait_color(target, old=None, warm=True):
        deadline = time.monotonic() + 8
        start = None
        while time.monotonic() < deadline:
            try:
                event = events.get(timeout=max(0.001, deadline - time.monotonic()))
            except Empty:
                break
            if not event:
                raise RuntimeError("Wayland probe closed")
            if event[0] == "K":
                start = int(event[1])
                continue
            received, color = int(event[1]), event[3]
            right_pixels.add(event[4])
            if old is None and color == target:
                return
            if start is None:
                continue
            if color == target:
                return (received - start) / 1e6
            if warm and color != old:
                raise AssertionError(
                    f"unexpected frame {color} between {old} and {target}"
                )
        raise TimeoutError(f"waiting for frame {target}")

    colors = ["{:02x}{:02x}{:02x}".format(*c) for c in COLORS]
    old = colors[0]
    wait_color(old)
    rng = random.Random(1057)

    dispatched = bytearray()

    def measure(key, target, warm=True):
        nonlocal old
        if key in ("a", "b"):
            dispatched.extend(key.encode())
        time.sleep(rng.uniform(0.027, 0.071))
        probe.stdin.write(key)
        probe.stdin.flush()
        duration = wait_color(target, old, warm=warm)
        old = target
        return duration

    measure("s", colors[1], warm=False)
    measure("s", colors[0], warm=False)
    tabs = [measure("s", colors[1 - i % 2]) for i in range(args.tabs)]
    keys = [measure("ab"[i % 2], colors[2 + i % 2]) for i in range(args.keys)]
    rex(
        "split",
        "-s",
        session,
        "--split=right",
        "--focus=false",
        "--shell=none",
        "--",
        sys.executable,
        "-B",
        HERE / "responsiveness.py",
        "flood",
    )
    time.sleep(0.4)

    def next_key(warm=True):
        return (
            measure("b", colors[3], warm)
            if old == colors[2]
            else measure("a", colors[2], warm)
        )

    next_key(warm=False)
    right_pixels.clear()
    loaded = [next_key() for _ in range(args.keys)]
    differences = {int(c[:2], 16) - int(c[4:], 16) for c in right_pixels}
    assert max(differences) > 45 and min(differences) < -45, right_pixels
    probe.stdin.write(BURST.decode())
    probe.stdin.flush()
    received = wait_for(
        lambda: trace.read_bytes() if trace.exists() else None,
        "ordered typing burst at foreground PTY",
    )
    assert received == dispatched + BURST, "lost, repeated or reordered input"
    print(
        f"{len(dispatched)} individual keys and {len(BURST)} burst keys arrived in order"
    )
    results = {"warm_tab": tabs, "key": keys, "key_busy_split": loaded}
    print("samples_ms", json.dumps(results))
    for kind, samples in results.items():
        p95 = sorted(samples)[(len(samples) * 95 + 99) // 100 - 1]
        print(
            f"{kind}: n={len(samples)} median={statistics.median(samples):.2f} ms p95={p95:.2f} ms"
        )


if __name__ == "__main__":
    if sys.argv[1:2] == ["--pty"]:
        terminal_program(
            int(sys.argv[2]), Path(sys.argv[3]) if len(sys.argv) > 3 else None
        )
    else:
        parser = argparse.ArgumentParser(
            description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
        )
        parser.add_argument("binary", type=Path)
        parser.add_argument("--screencopy", required=True, type=Path)
        parser.add_argument("--keyboard", required=True, type=Path)
        parser.add_argument("--device", required=True, type=Path)
        parser.add_argument("--icd", required=True, type=Path)
        parser.add_argument("--keys", type=int, default=40)
        parser.add_argument("--tabs", type=int, default=30)
        parser.add_argument(
            "--panes", action="store_true", help="measure rendering across eight panes"
        )
        parser.add_argument(
            "--ssh-30ms",
            action="store_true",
            help="test real SSH with 30 ms loopback RTT",
        )
        parser.add_argument(
            "--inside-delay-namespace", action="store_true", help=argparse.SUPPRESS
        )
        args = parser.parse_args()
        if args.keys < 3 or args.tabs < 1:
            parser.error("at least three keys and one tab switch are required")
        if args.ssh_30ms and not args.inside_delay_namespace:
            from ssh_forward import delayed_ssh_command

            command = delayed_ssh_command(
                [
                    sys.executable,
                    "-B",
                    __file__,
                    *sys.argv[1:],
                    "--inside-delay-namespace",
                ],
                parser.error,
            )
            os.execvp(command[0], command)
        with (
            tempfile.TemporaryDirectory(prefix="rex-wayland-perf-") as tmp,
            ExitStack() as stack,
        ):
            try:
                run_wayland_performance(Path(tmp), stack, args)
            except BaseException:
                for log in Path(tmp).glob("*.log"):
                    print(
                        log.name,
                        log.read_text(errors="replace")[-1500:],
                        file=sys.stderr,
                    )
                raise
