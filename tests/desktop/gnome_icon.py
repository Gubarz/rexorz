#!/usr/bin/env python3
"""Check live window artwork using python3 tests/desktop/gnome_icon.py BINARY."""

import json
import os
from contextlib import ExitStack
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

from harness import stop, until
from workspace import wait_for_unmount

PROBE = """
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Shell from 'gi://Shell';

export function init() {
    const tracker = Shell.WindowTracker.get_default();
    const report = Gio.File.new_for_path(GLib.get_home_dir() + '/app-icon.json');
    let previous;
    GLib.timeout_add(GLib.PRIORITY_DEFAULT, 100, () => {
        for (const {meta_window: window} of global.get_window_actors()) {
            const app = tracker.get_window_app(window);
            if (app?.get_id() !== 'io.github.gubarz.Rexorz.desktop')
                continue;
            const data = JSON.stringify([window.get_stable_sequence(), window.get_wm_class(),
                app.get_app_info()?.get_icon()?.to_string()]);
            if (data !== previous) {
                report.replace_contents(new TextEncoder().encode(data),
                    null, false, Gio.FileCreateFlags.REPLACE_DESTINATION, null);
                previous = data;
            }
            break;
        }
        return GLib.SOURCE_CONTINUE;
    });
}

export async function run() {
    await new Promise(() => {});
}
"""


def exercise(binary, home):
    def rex(*args):
        return subprocess.check_output(
            ["rex", "--autostart=false", "-S", home / "server.sock", *args],
            text=True,
            stderr=subprocess.STDOUT,
            timeout=8,
        )

    def icon(name):
        report = home / "app-icon.json"
        if not report.exists():
            return None
        sequence, window_class, selected = json.loads(report.read_text())
        if window_class == "io.github.gubarz.Rexorz" and (selected or "").endswith(
            f".{name}.png"
        ):
            return sequence

    with ExitStack() as cleanup:

        def start(log, *args, **kwargs):
            stream = cleanup.enter_context((home / log).open("w"))
            process = subprocess.Popen(
                args, stdout=stream, stderr=subprocess.STDOUT, **kwargs
            )
            cleanup.callback(stop, process)
            return process

        (home / "probe.js").write_text(PROBE)
        start(
            "gnome.log",
            "gnome-shell",
            "--headless",
            "--wayland",
            "--no-x11",
            "--mode=user",
            "--virtual-monitor=1024x768",
            "--wayland-display=rexorz-icon",
            "--automation-script",
            home / "probe.js",
        )
        until("GNOME Wayland socket", (home / "rexorz-icon").is_socket)
        start(
            "rex.log",
            "rex",
            "server",
            "run",
            "--restore=false",
            "--listen",
            home / "server.sock",
            "--state-dir",
            home / "server-state",
        )
        until("Rex control socket", (home / "server.sock").is_socket)
        session = json.loads(rex("new", "--json", "App Icon"))["session_id"]
        desktop = start(
            "desktop.log",
            binary,
            "--socket",
            home / "server.sock",
            "--session",
            session,
            env={**os.environ, "WAYLAND_DISPLAY": "rexorz-icon"},
        )
        sequence = until(
            "GNOME tracks the Fossil window", lambda: icon("fossil"), seconds=16
        )
        rows = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
            "clients"
        ]
        client = next(
            row["client_id"]
            for row in rows
            if row["principal"].get("pid") == desktop.pid
        )
        rex(
            "-C",
            client,
            "do",
            "-s",
            session,
            "client.setting.interface.app_icon.selection",
            "--args",
            '{"value":"iris"}',
        )
        assert (
            until(
                "GNOME shows Iris on the live window", lambda: icon("iris"), seconds=16
            )
            == sequence
        )
        assert desktop.poll() is None
        print("PASS GNOME refreshed the icon on the original Rexorz window")


def main():
    binary = Path(sys.argv[1]).resolve()
    if sys.argv[2:] == ["--private"]:
        home = Path(os.environ["HOME"])
        try:
            exercise(binary, home)
        except Exception:
            for log in ("gnome.log", "rex.log", "desktop.log", "app-icon.json"):
                path = home / log
                if path.exists():
                    print(path.read_text(errors="replace")[-4000:], file=sys.stderr)
            raise
        return 0

    for command in ("gnome-shell", "dbus-run-session", "rex"):
        if not shutil.which(command):
            print(f"SKIP install {command}")
            return 77
    with tempfile.TemporaryDirectory(prefix="rex-gnome-icon-") as home:
        env = {
            k: os.environ[k]
            for k in ("PATH", "LANG", "LD_LIBRARY_PATH")
            if k in os.environ
        }
        env.update(
            {
                key: home
                for key in (
                    "HOME",
                    "XDG_CONFIG_HOME",
                    "XDG_DATA_HOME",
                    "XDG_STATE_HOME",
                    "XDG_CACHE_HOME",
                    "XDG_RUNTIME_DIR",
                    "REX_RUNTIME_DIR",
                )
            }
        )
        env.update(
            XDG_CURRENT_DESKTOP="GNOME", GSETTINGS_BACKEND="memory", SHELL="/bin/sh"
        )
        try:
            return subprocess.run(
                [
                    "dbus-run-session",
                    "--",
                    sys.executable,
                    "-B",
                    __file__,
                    binary,
                    "--private",
                ],
                env=env,
                timeout=65,
            ).returncode
        finally:
            wait_for_unmount(home)


if __name__ == "__main__":
    sys.exit(main())
