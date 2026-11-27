#!/usr/bin/env python3
"""Exercise all seven update actions on disposable copies of the real application.

Run under xvfb-run and dbus-run-session with the same dependencies as workspace.py,
plus Python cryptography. Example: xvfb-run -a dbus-run-session -- python3
tests/desktop/updates.py target/release/rexorz
"""

import base64
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import signal
import subprocess
import sys

from harness import stop, until
from suites import trace_actions
import tempfile
import time

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from Xlib import X, display
import contextlib


def wait(check, message):
    return until(message, check, seconds=20)


def exercise(root, binary):
    allowed = (
        "PATH",
        "LANG",
        "DISPLAY",
        "XAUTHORITY",
        "DBUS_SESSION_BUS_ADDRESS",
        "LD_LIBRARY_PATH",
        "XDG_DATA_DIRS",
        "VK_DRIVER_FILES",
        "VK_ICD_FILENAMES",
        "LIBGL_ALWAYS_SOFTWARE",
    )
    env = {
        **{k: os.environ[k] for k in allowed if k in os.environ},
        "HOME": str(root),
        "XDG_CONFIG_HOME": str(root / "config"),
        "XDG_STATE_HOME": str(root / "state"),
        "XDG_CACHE_HOME": str(root / "cache"),
        "XDG_RUNTIME_DIR": str(root),
        "REX_RUNTIME_DIR": str(root),
        "SHELL": "/bin/sh",
    }
    destination = root / "bin" / "rexorz"
    destination.parent.mkdir(mode=0o700)
    shutil.copy(binary, destination)
    key = Ed25519PrivateKey.generate()
    feeds = {channel: root / channel for channel in ("preview", "snapshot")}
    for path in feeds.values():
        path.mkdir()
    config = root / "config" / "rexorz" / "updates.json"
    config.parent.mkdir(parents=True)
    config.write_text(
        json.dumps(
            {
                "public_key": base64.b64encode(
                    key.public_key().public_bytes_raw()
                ).decode(),
                "executable": str(destination),
                "initial_sequence": 1,
                "feeds": {ch: str(p) for ch, p in feeds.items()},
            }
        )
    )

    def publish(channel, sequence):
        parent = feeds[channel]
        artifact = parent / "rexorz"
        shutil.copyfile(binary, artifact)
        with artifact.open("ab") as f:
            f.write(f"\nfixture release {sequence}\n".encode())
        with artifact.open("rb") as f:
            checksum = hashlib.file_digest(f, "sha256").hexdigest()
        manifest = json.dumps(
            {
                "product": "rexorz",
                "os": "linux",
                "arch": platform.machine(),
                "version": f"fixture-{sequence}",
                "channel": channel,
                "sequence": sequence,
                "artifact": artifact.name,
                "size": artifact.stat().st_size,
                "sha256": checksum,
            }
        ).encode()
        (parent / "release.json").write_text(
            json.dumps(
                {
                    "manifest": base64.b64encode(manifest).decode(),
                    "signature": base64.b64encode(key.sign(manifest)).decode(),
                }
            )
        )
        return checksum

    publish("preview", 1)
    socket = root / "server.sock"
    (root / "init.lua").touch()
    server = subprocess.Popen(
        [
            "rex",
            "server",
            "run",
            "--restore=false",
            "--listen",
            socket,
            "--state-dir",
            root / "server-state",
            "--config",
            root / "init.lua",
        ],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    app = None
    x = None
    try:
        x = display.Display()
        wait(socket.exists, "server socket")

        @trace_actions
        def rex(*args):
            return json.loads(
                subprocess.check_output(
                    ["rex", "-S", socket, "--timeout", "15s", *args],
                    env=env,
                    text=True,
                    timeout=18,
                )
            )

        session = rex("new", "--json")["session_id"]

        def view():
            state = rex("api", "call", "-s", session, "session.view")
            return next(
                w
                for w in state["windows"]
                if w["window_id"] == state["active_window_id"]
            )

        block = view()["focused_block_id"]
        marker = "continued-through-signed-updates"
        rex(
            "api",
            "call",
            "-s",
            session,
            "com.superlogical.terminal.write",
            json.dumps(
                {"block_id": block, "args": {"data": f"printf '%s\\n' {marker}\n"}}
            ),
        )

        def terminal_has_marker():
            reply = rex(
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.terminal.format",
                json.dumps({"block_id": block, "args": {"trim": True}}),
            )
            return marker in reply["content"].splitlines()

        wait(terminal_has_marker, "original PTY printed its marker")
        # Signing configuration and background startup are supported together.
        # An automatic check may finish before the process has shown any window.
        preferences = config.with_name("preferences.json")
        preferences.write_text(
            json.dumps(
                {"options": {"client.setting.interface.launch.show_window": False}}
            )
        )
        journal = root / "state/rexorz/updates/state.json"
        background = subprocess.Popen([destination], env=env)
        try:
            wait(
                lambda: journal.is_file()
                and json.loads(journal.read_text()).get("last_check"),
                "hidden startup completed a signed feed check",
            )
            time.sleep(0.3)
            assert (
                background.poll() is None
            ), "checking the feed closed the background application"
            subprocess.run(
                [destination, "--toggle-visibility"], env=env, check=True, timeout=6
            )
            wait(
                lambda: any(
                    row["principal"].get("pid") == background.pid
                    for row in rex("api", "call", "client.list", '{"kinds":["app"]}')[
                        "clients"
                    ]
                    or []
                ),
                "hidden instance remained available for D-Bus activation",
            )
        finally:
            if background.poll() is None:
                background.terminate()
            background.wait(6)
        preferences.unlink()
        # Give the visible instance its own first check so the status timestamp
        # below proves its startup task has completed before changing channels.
        journal.unlink()
        app = subprocess.Popen(
            [destination],
            env=env,
            start_new_session=True,
        )

        def connected(skip=()):
            clients = (
                rex("api", "call", "client.list", '{"kinds":["app"]}')["clients"] or []
            )
            for row in clients:
                pid = row["principal"].get("pid")
                if (
                    pid
                    and pid not in skip
                    and Path(f"/proc/{pid}/exe").resolve() == destination
                ):
                    return pid, row["client_id"]

        pid, client = wait(connected, "initial workspace")

        def owns_activation(owner):
            try:
                inode = next(
                    line.split(maxsplit=7)[6]
                    for line in Path("/proc/net/unix").read_text().splitlines()[1:]
                    if line.endswith(" " + str(root / "rexorz-activate.sock"))
                )
                for fd in Path(f"/proc/{owner}/fd").iterdir():
                    with contextlib.suppress(FileNotFoundError):
                        if os.readlink(fd) == f"socket:[{inode}]":
                            return True
            except (FileNotFoundError, StopIteration):
                pass
            return False

        wait(
            lambda: owns_activation(pid), "old desktop owns single-instance activation"
        )
        subprocess.run([destination], env=env, check=True, timeout=6)
        assert connected({pid}) is None

        pid_atom = x.intern_atom("_NET_WM_PID")
        roots = x.screen().root

        def visible_windows():
            return [
                w
                for w in roots.query_tree().children
                if (p := w.get_full_property(pid_atom, X.AnyPropertyType))
                and p.value[0] == pid
                and w.get_attributes().map_state == X.IsViewable
            ]

        window = wait(visible_windows, "mapped initial workspace")[0]
        window.configure(stack_mode=X.Above)
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()

        def act(name, **args):
            return rex(
                "-C",
                client,
                "do",
                "--json",
                "-s",
                session,
                "client.update." + name,
                "--args",
                json.dumps(args),
            )

        wait(
            lambda: act("status").get("phase") == "up_to_date",
            "visible startup finished checking the signed feed",
        )
        publish("snapshot", 2)
        assert act("set_channel", channel="snapshot")["channel"] == "snapshot"
        assert act("check")["update"]["version"] == "fixture-2"
        assert act("set_automation", level="download")["update_downloaded"]
        assert act("accept_when_idle")["phase"] == "waiting_for_idle"
        time.sleep(1.2)
        assert app.poll() is None, "deferred updater replaced the visible workspace"
        for w in wait(visible_windows, "mapped workspace"):
            w.unmap()
        x.sync()
        second, client = wait(
            lambda: connected({pid}), "relaunch after last window was hidden"
        )
        assert app.wait(8) == 0
        wait(
            lambda: owns_activation(second),
            "replacement owns single-instance activation",
        )
        subprocess.run([destination], env=env, check=True, timeout=6)
        assert connected({pid, second}) is None
        wait(
            lambda: act("status").get("installed_sequence") == 2,
            "release 2 loaded its journal",
        )
        assert view()["focused_block_id"] == block
        assert terminal_has_marker()
        publish("snapshot", 3)
        assert act("install")["phase"] == "relaunching"
        third, client = wait(
            lambda: connected({pid, second}), "noninteractive release 3"
        )
        wait(
            lambda: act("status").get("installed_sequence") == 3,
            "release 3 loaded its journal",
        )
        assert view()["focused_block_id"] == block
        assert terminal_has_marker()
        publish("snapshot", 4)
        assert act("accept")["phase"] == "relaunching"
        _, client = wait(lambda: connected({pid, second, third}), "accepted release 4")
        wait(
            lambda: act("status").get("installed_sequence") == 4,
            "release 4 loaded its journal",
        )
        assert view()["focused_block_id"] == block
        assert terminal_has_marker()
    finally:
        try:
            if app:
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(app.pid, signal.SIGTERM)
                try:
                    app.wait(5)
                except subprocess.TimeoutExpired:
                    with contextlib.suppress(ProcessLookupError):
                        os.killpg(app.pid, signal.SIGKILL)
                    app.wait()
        finally:
            stop(server, seconds=5)
            if x is not None:
                x.close()


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="rex-signed-updates-") as tmp:
        exercise(Path(tmp), Path(sys.argv[1]).resolve())
    print(
        "PASS: seven update actions, visibility gate, signed installs, CLI replies and PTY preservation"
    )
