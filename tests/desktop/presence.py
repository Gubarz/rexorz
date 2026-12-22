#!/usr/bin/env python3
"""Exercise the five desktop-presence actions on a private Rex server and desktop.

Run `python3 tests/desktop/presence.py target/debug/rexorz [--wayland]`.
X11 uses Xvfb and Openbox. Wayland uses a headless Sway compositor. Both
use a private D-Bus session and a recording StatusNotifierWatcher. Add
`--workspace` to the Wayland run to verify setup, hosts, files and diagnostics.
Use `--wayland --ssh-file-clipboard` to paste real Nautilus selections over SSH.
Use `--wayland --ssh-export` to cancel and retry a folder drag into Nautilus.
Use `--window-resize` with either backend to drag each window border and corner.
"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import sys

from suites import trace_actions
import tempfile
from contextlib import ExitStack

from harness import stop, until
from workspace import skip, wait_for_unmount
from Xlib import X, display
from Xlib.error import BadWindow
import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

WAYLAND_SEAT_MODES = ("--workspace", "--ssh-file-clipboard", "--ssh-export")
WATCHER = "org.kde.StatusNotifierWatcher"
SNI = "org.kde.StatusNotifierItem"
VIS = "client.setting.interface.app_icon.show_app_icon"
LAUNCH = "client.setting.interface.launch.show_window"


def watcher(path):
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    name = dbus.service.BusName(WATCHER, bus)

    class Watch(dbus.service.Object):
        @dbus.service.method(WATCHER, in_signature="s")
        def RegisterStatusNotifierItem(self, instance):
            path.write_text(str(instance))

    obj = None

    def export():
        nonlocal obj
        if obj is None:
            obj = Watch(name, "/StatusNotifierWatcher")
        return False

    def item_owner_changed(service, _old, owner):
        if obj is None and owner and service.startswith(SNI + "-"):
            GLib.timeout_add(600, export)

    bus.add_signal_receiver(
        item_owner_changed,
        dbus_interface="org.freedesktop.DBus",
        signal_name="NameOwnerChanged",
    )
    path.with_suffix(".ready").touch()
    GLib.MainLoop().run()
    return obj


def run(binary, home, wayland):
    with ExitStack() as stack:

        def spawn(*args):
            output = (home / ("run-" + Path(args[0]).name + ".log")).open("ab")
            stack.callback(output.close)
            proc = subprocess.Popen(args, stdout=output, stderr=output)
            stack.callback(stop, proc)
            return proc

        # Observe opening the system privacy panel without altering host settings.
        program = home / "gnome-control-center"
        program.write_text('#!/bin/sh\nprintf "%s" "$1" > "$HOME/privacy-panel"\n')
        program.chmod(0o700)
        os.environ["PATH"] = str(home) + ":" + os.environ["PATH"]
        registry = home / "registered"
        spawn(sys.executable, __file__, "--watcher", registry)
        until("watcher owns its name", registry.with_suffix(".ready").exists)
        if wayland:
            config = home / "sway.config"
            config.write_text(
                "xwayland disable\nseat seat0 fallback true\noutput * mode 1024x768\n"
            )
            compositor = spawn("sway", "--config", config)
            os.environ["SWAYSOCK"] = str(
                until(
                    "private Sway IPC socket",
                    lambda: next(home.glob("sway-ipc*"), None),
                )
            )
            os.environ["WAYLAND_DISPLAY"] = until(
                "Wayland output",
                lambda: next(
                    (f.name for f in home.glob("wayland-*") if f.is_socket()), None
                ),
            )

            def output_ready():
                if compositor.poll() is not None:
                    raise RuntimeError("Sway exited before it enabled an output")
                response = subprocess.run(
                    ["swaymsg", "-r", "-t", "get_outputs"],
                    capture_output=True,
                    timeout=2,
                )
                if response.returncode:
                    return False
                return any(
                    output.get("active")
                    and (output.get("current_mode") or {}).get("width", 0) > 0
                    for output in json.loads(response.stdout)
                )

            until("active Sway output", output_ready)
            seat_display = None
            if any(
                mode in sys.argv for mode in (*WAYLAND_SEAT_MODES, "--window-resize")
            ):
                # Xvfb provides input to the nested compositor only. Rex and its
                # clipboard client receive a native Wayland environment.
                seat_display = display.Display()
                stack.callback(seat_display.close)
                os.environ.pop("DISPLAY", None)
                os.environ.pop("XAUTHORITY", None)

            def tree():
                return json.loads(
                    subprocess.check_output(["swaymsg", "-t", "get_tree"])
                )

            def views(node):
                if node.get("app_id"):
                    yield node
                for child in node.get("nodes", []) + node.get("floating_nodes", []):
                    yield from views(child)

            def all_windows():
                return list(views(tree()))

            if "--ssh-export" in sys.argv:
                from external_drop import check_wayland_export

                return check_wayland_export(
                    binary,
                    home,
                    stack,
                    os.environ.copy(),
                    seat_display,
                    all_windows,
                    until,
                    stop,
                    skip,
                )
            if "--ssh-file-clipboard" in sys.argv:
                from file_clipboard import check_file_clipboard

                return check_file_clipboard(
                    binary,
                    home,
                    stack,
                    os.environ.copy(),
                    until,
                    stop,
                    skip,
                    wayland_windows=all_windows,
                    seat=seat_display,
                )
        else:
            x = display.Display()
            stack.callback(x.close)
            spawn("openbox")
            root = x.screen().root

            def prop(w, key):
                return w.get_full_property(x.intern_atom(key), X.AnyPropertyType)

            until("Openbox", lambda: prop(root, "_NET_SUPPORTING_WM_CHECK"))
            if "--window-resize" in sys.argv:
                # Exercise client-side decoration negotiation on this private X server.
                # Openbox itself handles the ensuing _NET_WM_MOVERESIZE request.
                root.change_property(
                    x.intern_atom("_NET_SUPPORTED"),
                    x.intern_atom("ATOM"),
                    32,
                    [x.intern_atom("_GTK_FRAME_EXTENTS")],
                    X.PropModeAppend,
                )
                x.sync()

            def all_windows():
                ids = prop(root, "_NET_CLIENT_LIST")
                return (
                    [x.create_resource_object("window", int(i)) for i in ids.value]
                    if ids
                    else []
                )

        def find(title="Rexorz"):
            for w in all_windows():
                if wayland and w.get("name") == title:
                    return w
                if not wayland:
                    try:
                        p = prop(w, "_NET_WM_NAME")
                    except BadWindow:
                        continue
                    if p and bytes(p.value).decode() == title:
                        return w

        socket = home / "server.sock"
        config = home / "init.lua"
        config.touch()
        spawn(
            "rex",
            "server",
            "run",
            "--restore=false",
            "--listen",
            socket,
            "--state-dir",
            home / "server-state",
            "--config",
            config,
        )
        until("private server", socket.exists)
        os.environ["REX_SERVER"] = str(socket)

        @trace_actions
        def rex(*args):
            return subprocess.check_output(
                ["rex", "--autostart=false", "-S", socket, *args],
                text=True,
                stderr=subprocess.STDOUT,
                timeout=7,
            )

        rex("new", "Desktop")
        sid = json.loads(rex("ls", "--json"))["sessions"][0]["session_id"]

        def client_id(pid):
            clients = json.loads(
                rex("api", "call", "client.list", '{"kinds":["app"]}')
            )["clients"]
            return next(
                (
                    c["client_id"]
                    for c in clients or []
                    if c["principal"].get("pid") == pid
                    and c.get("connection_state") != "lost"
                ),
                None,
            )

        icon_dir = home / "icons/hicolor/256x256/apps"
        icon_dir.mkdir(parents=True)
        fossil_icon = icon_dir / "io.github.gubarz.Rexorz.fossil.png"
        fossil_icon.write_bytes(b"stale generated icon")

        proc = spawn(binary, "--socket", socket, "--session", sid)

        def registered():
            if proc.poll() is not None:
                raise RuntimeError(
                    f"rexorz exited with status {proc.returncode} before registration"
                )
            return client_id(proc.pid)

        client = until("desktop client", registered)
        window = until("workspace", find)

        def perform(id, **args):
            return rex("-C", client, "do", "-s", sid, id, "--args", json.dumps(args))

        if "--window-resize" in sys.argv:
            from window_resize import check_window_resize

            return check_window_resize(
                seat_display if wayland else x, wayland, find, perform
            )

        if "--workspace" in sys.argv:
            from wayland_workspace import check_wayland_workspace

            check_wayland_workspace(
                home,
                rex,
                sid,
                client,
                perform,
                all_windows,
                proc.pid,
                window,
                seat_display,
            )
            return

        def item():
            until("tray registered", registry.exists)
            return dbus.SessionBus().get_object(
                registry.read_text(), "/StatusNotifierItem"
            )

        def tray_value(key):
            return dbus.Interface(item(), "org.freedesktop.DBus.Properties").Get(
                SNI, key
            )

        until("tray active", lambda: tray_value("Status") == "Active")
        assert tray_value("IconName") == "io.github.gubarz.Rexorz.fossil"
        packaged_icon = Path(__file__).resolve().parents[2] / "packaging/rexorz.png"
        fossil = packaged_icon.read_bytes()
        until(
            "Fossil replaced the stale window icon cache",
            lambda: fossil_icon.read_bytes() == fossil,
        )
        width, height, data = tray_value("IconPixmap")[0]
        assert (width, height) == (48, 48) and len(data) == width * height * 4
        assert any(data)

        app_id = "io.github.gubarz.Rexorz"

        def window_icon():
            w = find()
            if not w:
                return False
            if wayland:
                return w["app_id"] == app_id
            bitmap = prop(w, "_NET_WM_ICON")
            return (
                bitmap
                and len(bitmap.value) == 2 + 128 * 128
                and tuple(bitmap.value[:2]) == (128, 128)
                and app_id in w.get_wm_class()
            )

        until("Fossil window artwork", window_icon)
        icon_action = "client.setting.interface.app_icon.selection"
        entry = home / "applications" / f"{app_id}.desktop"

        def launcher_icon(name):
            fields = dict(
                line.split("=", 1)
                for line in entry.read_text().splitlines()
                if "=" in line
            )
            assert (
                fields.get("NoDisplay") != "true" and fields["StartupWMClass"] == app_id
            )
            assert Path(fields["TryExec"]).resolve() == binary.resolve()
            expected = icon_dir / f"{app_id}.{name}.png"
            return Path(fields["Icon"]) == expected and expected.is_file()

        until(
            "visible launcher for the running window", lambda: launcher_icon("fossil")
        )
        original_pixels = (
            tuple(prop(window, "_NET_WM_ICON").value) if not wayland else None
        )
        perform(icon_action, value="ember")
        until(
            "Ember tray artwork",
            lambda: tray_value("IconName") == "io.github.gubarz.Rexorz.ember",
        )
        assert bytes(tray_value("IconPixmap")[0][2]) != bytes(data)
        assert launcher_icon("ember")
        if original_pixels is not None:
            until(
                "Ember window artwork",
                lambda: tuple(prop(window, "_NET_WM_ICON").value) != original_pixels,
            )
        perform(icon_action, value="iris")
        perform(icon_action, value="fossil")
        until(
            "final app icon selection wins",
            lambda: launcher_icon("fossil")
            and tray_value("IconName") == "io.github.gubarz.Rexorz.fossil",
        )
        perform(VIS, value="dockOnly")
        until("no tray in dock-only mode", lambda: tray_value("Status") == "Passive")
        perform(VIS, value="menuBarOnly")
        assert tray_value("Status") == "Passive"
        perform("client.permissions")
        permissions = until(
            "permissions window", lambda: find("Rexorz System Permissions")
        )
        if wayland:
            subprocess.run(
                ["swaymsg", f"[con_id={permissions['id']}] focus"],
                check=True,
                stdout=subprocess.DEVNULL,
            )

            def activate_panel():
                if (home / "privacy-panel").exists():
                    return True
                subprocess.run(["wtype", "-k", "Return"], check=True)
                return (home / "privacy-panel").exists()

            until("activate focused Wayland permission window", activate_panel)
        else:
            from Xlib.ext import xtest
            from Xlib import XK

            permissions.set_input_focus(X.RevertToParent, X.CurrentTime)
            key = x.keysym_to_keycode(XK.string_to_keysym("Return"))
            for event_type in (X.KeyPress, X.KeyRelease):
                xtest.fake_input(x, event_type, key)
            x.sync()
        until(
            "opened system privacy settings",
            lambda: (home / "privacy-panel").exists()
            and (home / "privacy-panel").read_text() == "privacy",
        )
        if wayland:
            subprocess.run(
                ["swaymsg", f"[con_id={permissions['id']}] kill"],
                check=True,
                stdout=subprocess.DEVNULL,
            )
        else:
            from Xlib.protocol import event

            permissions.send_event(
                event.ClientMessage(
                    window=permissions,
                    client_type=x.intern_atom("WM_PROTOCOLS"),
                    data=(
                        32,
                        [x.intern_atom("WM_DELETE_WINDOW"), X.CurrentTime, 0, 0, 0],
                    ),
                )
            )
            x.sync()
        until("permission window closed", lambda: not find("Rexorz System Permissions"))
        if wayland:
            original = find()
            wid = original["id"]
            subprocess.run(
                ["swaymsg", f"[con_id={wid}] focus"],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            perform("client.visibility.toggle")

            def in_scratch(node, under=False):
                under = under or node.get("name") == "__i3_scratch"
                return (node.get("id") == wid and under) or any(
                    in_scratch(n, under)
                    for n in node.get("nodes", []) + node.get("floating_nodes", [])
                )

            until("workspace hidden in Sway", lambda: in_scratch(tree()))
            subprocess.run([binary, "--toggle-visibility"], check=True, timeout=5)
            until(
                "global invocation restores tiled Wayland window",
                lambda: not in_scratch(tree()) and find()["id"] == wid,
            )
        else:
            window = find()
            window.set_input_focus(X.RevertToParent, X.CurrentTime)
            x.sync()
            perform("client.visibility.toggle")
            until("workspace minimized", lambda: window.get_wm_state().state == 3)
            subprocess.run([binary, "--toggle-visibility"], check=True, timeout=5)
            until(
                "global invocation restores workspace",
                lambda: window.get_wm_state().state == 1,
            )
        perform(LAUNCH, value=False)
        perform("client.window.close")
        until("background client", lambda: proc.poll() is None and not find())
        until("tray only when closed", lambda: tray_value("Status") == "Active")
        dbus.Interface(item(), SNI).Activate(0, 0)
        until("tray reopens workspace", find)
        until("tray hidden with window open", lambda: tray_value("Status") == "Passive")
        stop(proc)
        registry.unlink()
        background = spawn(binary)
        until("background launch registered", registry.exists)
        assert background.poll() is None and not find()
        until(
            "Fossil tray artwork on background launch",
            lambda: tray_value("IconName") == "io.github.gubarz.Rexorz.fossil",
        )
        subprocess.run([binary], check=True, timeout=5)
        until("desktop launcher restored window", find)
        assert client_id(background.pid)
        stop(background)
        explicit = spawn(binary, "--session", sid, "--socket", socket)
        until("explicit target overrides background launch", find)
        client = until("explicit target attached", lambda: client_id(explicit.pid))
        if not wayland:
            prefix = "client.setting.interface.quick_terminal."
            perform(
                "client.settings.set",
                values={
                    prefix + "edge": "top",
                    prefix + "width": 80,
                    prefix + "height": 60,
                    prefix + "style": "custom",
                    prefix + "opacity": 46,
                    prefix + "hide_on_blur": False,
                },
            )
        perform("client.quick_terminal.toggle")
        quick = until(
            "separate Quick Terminal window", lambda: find("Rexorz Quick Terminal")
        )
        if not wayland:
            desktop = root.get_geometry()
            size = quick.get_geometry()
            assert abs(size.width - desktop.width * 0.8) <= 1
            assert abs(size.height - desktop.height * 0.6) <= 1

            def docked():
                position = root.translate_coords(quick, 0, 0)
                state = prop(quick, "_NET_WM_STATE")
                return (
                    abs(position.x - (desktop.width - size.width) / 2) <= 4
                    and 0 <= position.y <= 32
                    and state
                    and x.intern_atom("_NET_WM_STATE_ABOVE") in state.value
                )

            def transparent_terminal():
                pixels = quick.get_image(
                    size.width // 2, size.height // 2, 80, 60, X.ZPixmap, 0xFFFFFFFF
                )
                return pixels.data[3::4].count(117) > 80 * 60 // 2

            until("Quick Terminal docked above regular windows", docked)
            until("terminal grid used the custom 46% opacity", transparent_terminal)
        subprocess.run([binary, "--quick-terminal"], check=True, timeout=5)
        until("Quick Terminal window hidden", lambda: not find("Rexorz Quick Terminal"))
        assert find() and explicit.poll() is None
        print("PASS action client.quick_terminal.toggle", flush=True)
        print(
            "PASS five desktop-presence actions on",
            "Wayland" if wayland else "X11",
            flush=True,
        )


if __name__ == "__main__":
    if sys.argv[1] == "--watcher":
        watcher(Path(sys.argv[2]))
    elif sys.argv[1] == "--session":
        run(Path(sys.argv[2]), Path(os.environ["HOME"]), "--wayland" in sys.argv)
    else:
        binary = Path(sys.argv[1]).resolve()
        wayland = "--wayland" in sys.argv
        seat_mode = next(
            (
                mode
                for mode in (*WAYLAND_SEAT_MODES, "--window-resize")
                if mode in sys.argv
            ),
            None,
        )
        if seat_mode in WAYLAND_SEAT_MODES and not wayland:
            skip(f"{seat_mode} requires --wayland")
        programs = ("sway", "swaymsg") if wayland else ("xvfb-run", "openbox")
        if wayland and not seat_mode:
            programs += ("wtype",)
        for name in programs:
            if not shutil.which(name):
                skip("install " + name)
        with tempfile.TemporaryDirectory(prefix="rex-presence-") as tmp:
            env = {
                k: os.environ[k]
                for k in [
                    "PATH",
                    "LANG",
                    "LD_LIBRARY_PATH",
                    "VK_DRIVER_FILES",
                    "VK_ICD_FILENAMES",
                    "XDG_DATA_DIRS",
                    "REX_AUDIT_ACTIONS",
                ]
                if k in os.environ
            }
            env.update(
                HOME=tmp,
                XDG_RUNTIME_DIR=tmp,
                XDG_CONFIG_HOME=tmp,
                XDG_DATA_HOME=tmp,
                XDG_CACHE_HOME=tmp,
                XDG_STATE_HOME=tmp,
                REX_RUNTIME_DIR=tmp,
                SHELL="/bin/sh",
            )
            cmd = [
                "dbus-run-session",
                "--",
                sys.executable,
                "-B",
                __file__,
                "--session",
                binary,
            ]
            xvfb = [
                "xvfb-run",
                "-n",
                str(1000 + os.getpid() % 40000),
                "-a",
                "-s",
                "-screen 0 1024x768x24 -nolisten tcp",
            ]
            if wayland:
                # pixman provides a software compositor. Match its presentation path
                # on machines that also expose a physical Vulkan GPU.
                if not env.get("VK_DRIVER_FILES") and not env.get("VK_ICD_FILENAMES"):
                    manifests = Path("/usr/share/vulkan/icd.d")
                    for name in (f"lvp_icd.{os.uname().machine}.json", "lvp_icd.json"):
                        if (manifests / name).is_file():
                            env["VK_DRIVER_FILES"] = str(manifests / name)
                            break
                env.update(
                    WLR_BACKENDS="headless",
                    WLR_RENDERER="pixman",
                    WLR_LIBINPUT_NO_DEVICES="1",
                )
                cmd += ["--wayland"]
                if seat_mode:
                    if seat_mode in (
                        "--workspace",
                        "--ssh-file-clipboard",
                    ) and not shutil.which("wl-paste"):
                        skip("install wl-clipboard")
                    if not shutil.which("xvfb-run"):
                        skip("install xvfb-run for the private Wayland input seat")
                    env["WLR_BACKENDS"] = "x11"
                    cmd = xvfb + cmd + [seat_mode]
            else:
                cmd = xvfb + cmd
                if seat_mode:
                    cmd.append(seat_mode)
            if seat_mode == "--ssh-export":
                from ssh_forward import delayed_ssh_command

                cmd = delayed_ssh_command(cmd, skip, limit_bandwidth=True)
            result = subprocess.run(cmd, env=env)
            if result.returncode:
                for log in Path(tmp).glob("run-*.log"):
                    print(
                        log.name,
                        log.read_text(errors="replace")[-1500:],
                        file=sys.stderr,
                    )
            wait_for_unmount(tmp)
            sys.exit(result.returncode)
