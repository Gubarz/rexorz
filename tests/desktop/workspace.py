#!/usr/bin/env python3
"""Exercise a GPUI workspace on a private X11 display and Rex server.

    cargo build --locked --release --features desktop --bin rexorz
    python3 tests/desktop/workspace.py target/release/rexorz
    python3 tests/desktop/workspace.py target/release/rexorz --reopen
    python3 tests/desktop/workspace.py target/release/rexorz --settings-navigation
    python3 tests/desktop/workspace.py target/release/rexorz --local-link
    python3 tests/desktop/workspace.py target/release/rexorz --ssh-forward
    python3 tests/desktop/workspace.py target/release/rexorz --ssh-drop
    python3 tests/desktop/workspace.py target/release/rexorz --pane-drag
    python3 tests/desktop/workspace.py target/release/rexorz --sidebar-resize
    python3 tests/desktop/workspace.py target/release/rexorz --clipboard
    python3 tests/desktop/workspace.py target/release/rexorz --terminal-browser
    python3 tests/desktop/workspace.py target/release/rexorz --ssh-clipboard
    python3 tests/desktop/workspace.py target/release/rexorz --ssh-file-clipboard
    python3 tests/desktop/workspace.py target/release/rexorz --responsiveness
    python3 tests/desktop/workspace.py target/release/rexorz --benchmark-local
    python3 tests/desktop/workspace.py target/release/rexorz --benchmark-ssh
    python3 tests/desktop/workspace.py target/release/rexorz --benchmark-ssh-30ms
    python3 tests/desktop/workspace.py target/release/rexorz --benchmark-drag
    python3 tests/desktop/workspace.py target/release/rexorz --benchmark-drag-ssh-30ms
    python3 tests/desktop/workspace.py target/release/rexorz --prior

Requires Rex, xvfb-run (Xvfb and xauth), dbus-run-session, Python Xlib,
Pillow with XCB support, and a Vulkan driver such as Mesa lavapipe.
The --prior groups additionally use Openbox for fullscreen and Tesseract for settings.
The --ssh-forward test uses OpenSSH, Chromium, and unprivileged Linux network namespaces.
The --ssh-drop test uses OpenSSH, GTK 3, and unprivileged mount and network namespaces.
The --ssh-file-clipboard test uses GNOME Files (Nautilus), xclip, OpenSSH, and
unprivileged mount and network namespaces.
The clipboard tests use xclip. The SSH variant also needs OpenSSH and unprivileged network namespaces.
Missing prerequisites exit with skip status 77.
"""

import csv
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
from contextlib import ExitStack
from harness import stop, until
from suites import PRIOR_SECTIONS, WORKSPACE_MODES, trace_actions


def skip(reason):
    print(f"SKIP: {reason}", file=sys.stderr)
    raise SystemExit(77)


try:
    from PIL import ImageGrab, features
    from Xlib import X, XK, display
    from Xlib.error import BadWindow
    from Xlib.ext import xtest
    from Xlib.protocol import event
except ImportError as error:
    skip(error)


def wait_for_unmount(tmp):
    # Portal and GVfs daemons can outlive their private D-Bus session briefly.
    # Wait for both FUSE mounts before TemporaryDirectory traverses the tree.
    until(
        "private filesystem shutdown",
        lambda: f" {tmp}/" not in Path("/proc/self/mountinfo").read_text(),
    )


def read_clipboard(x):
    requestor = x.screen().root.create_window(
        0, 0, 1, 1, 0, 0, X.InputOnly, X.CopyFromParent
    )
    utf8 = x.intern_atom("UTF8_STRING")
    prop = x.intern_atom("REX_TEST_CLIPBOARD")
    try:
        requestor.convert_selection(
            x.intern_atom("CLIPBOARD"), utf8, prop, X.CurrentTime
        )
        x.flush()

        def reply():
            while x.pending_events():
                if x.next_event().type == X.SelectionNotify:
                    return True
            return False

        until("X11 clipboard reply", reply)
        value = requestor.get_full_property(prop, utf8)
        return value.value.decode() if value else ""
    finally:
        requestor.destroy()
        x.flush()


def expect_refusal(operation):
    try:
        operation()
    except subprocess.CalledProcessError as error:
        assert (
            "unavailable" in error.output.lower() or "refused" in error.output.lower()
        ), error.output
    else:
        raise AssertionError("unavailable action unexpectedly succeeded")


def exercise(binary, directory, cleanup, mode=None):
    from appearance import check_extended_palettes
    from appearance_options import (
        check_appearance_options,
        check_border_motion,
        check_sidebar_width_and_motion,
    )
    from layout_actions import check_layout_actions
    from host_actions import check_host_actions, check_restart
    from setup_actions import check_setup_actions

    env = os.environ.copy()
    if mode == "--terminal-browser":
        from terminal_browser import prepare_terminal_browser

        prepare_terminal_browser()
        env["DO_NOT_TRACK"] = "1"
    if mode == "--bash-resize":
        from bash_resize import prepare_bash

        bash = shutil.which("bash")
        if not bash:
            skip("install Bash for the Readline pane resize test")
        env["SHELL"] = bash
        env["HISTFILE"] = str(directory / ".bash_history")
        prepare_bash(directory)

    def key(*names, grouped_releases=False):
        codes = [x.keysym_to_keycode(XK.string_to_keysym(name)) for name in names]
        assert all(codes), names
        for kind, sequence in ((X.KeyPress, codes), (X.KeyRelease, reversed(codes))):
            for code in sequence:
                xtest.fake_input(x, kind, code)
                if kind == X.KeyPress or not grouped_releases:
                    x.sync()
        x.sync()

    if mode == "--benchmark-ssh":
        from responsiveness import check_responsiveness
        from ssh_forward import ssh_workspace

        rex, session, _, x, process, _ = ssh_workspace(
            binary, directory, cleanup, env, until, stop, skip
        )
        return check_responsiveness(
            rex, session, x, key, until, extended=True, desktop_pid=process.pid
        )
    if mode == "--benchmark-drag-ssh":
        from drag_performance import check_drag_performance
        from ssh_forward import ssh_workspace

        rex, session, window, x, _, _ = ssh_workspace(
            binary, directory, cleanup, env, until, stop, skip
        )
        return check_drag_performance(rex, session, window, x, directory, until)
    if mode in ("--ssh-file-clipboard", "--ssh-opencode-image"):
        from file_clipboard import check_file_clipboard

        return check_file_clipboard(
            binary,
            directory,
            cleanup,
            env,
            until,
            stop,
            skip,
            opencode_image=mode == "--ssh-opencode-image",
        )
    if mode in ("--clipboard", "--ssh-clipboard") and not shutil.which("xclip"):
        skip("install xclip for an external X11 clipboard owner")
    if mode == "--ssh-clipboard":
        from clipboard import check_clipboard
        from ssh_forward import ssh_workspace

        rex, session, window, x, _, _ = ssh_workspace(
            binary, directory, cleanup, env, until, stop, skip
        )
        return check_clipboard(directory, rex, session, window, x, until, remote=True)
    if mode == "--ssh-forward":
        from ssh_forward import check_ssh_forward

        return check_ssh_forward(binary, directory, cleanup, env, until, stop, skip)
    if mode == "--listening-ports":
        from listening_ports import check_listening_ports

        return check_listening_ports(
            binary, directory, cleanup, env, until, stop, skip, read_clipboard
        )
    if mode == "--multi-host":
        from saved_host_picker import check_saved_host_picker
        from ssh_forward import start_ssh_desktop

        if not shutil.which("tesseract"):
            skip("install tesseract for the native Activity sidebar check")
        rex, _, remote, start = start_ssh_desktop(
            binary, directory, cleanup, env, until, stop, skip
        )
        address = remote.args[remote.args.index("--ssh") + 1]
        stop(remote)
        x = display.Display()
        cleanup.callback(x.close)
        return check_saved_host_picker(
            binary, directory, env, start, rex, address, x, until, check_activity=True
        )
    if mode == "--ssh-drop":
        from external_drop import check_ssh_drop

        return check_ssh_drop(binary, directory, cleanup, env, until, stop, skip)

    def launch(args, **kwargs):
        process = subprocess.Popen(args, env=env, cwd=directory, **kwargs)
        cleanup.callback(stop, process)
        return process

    x = display.Display()
    cleanup.callback(x.close)
    socket = directory / "server.sock"
    config = directory / "init.lua"
    config.touch()
    if mode == "--custom-actions":
        from custom_actions import prepare

        prepare(directory)
    if mode == "--program-resume":
        if not shutil.which("tesseract"):
            skip("install tesseract for the Program Resume check")
        from program_resume import prepare_program_resume

        prepare_program_resume(directory, config)
    if mode == "--server-settings":
        bin_dir = directory / "bin"
        bin_dir.mkdir()
        executable = bin_dir / "rex"
        shutil.copy2(shutil.which("rex", path=env["PATH"]), executable)
        helper = shutil.which("rex-net-tailscale", path=env["PATH"])
        if helper:
            shutil.copy2(helper, bin_dir / "rex-net-tailscale")
        env["PATH"] = os.pathsep.join((str(bin_dir), env["PATH"]))
    server_args = [
        "rex",
        "server",
        "run",
        "--restore=true" if mode == "--program-resume" else "--restore=false",
        "--listen",
        socket,
        "--state-dir",
        directory / "server-state",
        "--config",
        config,
    ]
    with (directory / "server.log").open("wb") as log:
        server = launch(server_args, stdout=log, stderr=log)
    until("private Rex server", socket.exists)
    if mode == "--server-settings":
        replacement = executable.with_name("rex-new")
        shutil.copy2(executable, replacement)
        replacement.replace(executable)

    @trace_actions
    def rex(*args):
        return subprocess.check_output(
            ["rex", "--autostart=false", "--timeout", "3s", "-S", socket, *args],
            text=True,
            env=env,
            cwd=directory,
            timeout=5,
            stderr=subprocess.STDOUT,
        )

    def client_id(pid):
        clients = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
            "clients"
        ]
        return next(
            (c["client_id"] for c in clients or [] if c["principal"].get("pid") == pid),
            None,
        )

    def state():
        return json.loads(rex("api", "call", "-s", session, "session.view"))

    def view():
        snapshot = state()
        return next(
            w
            for w in snapshot["windows"]
            if w["window_id"] == snapshot["active_window_id"]
        )

    def order():
        return [w["window_id"] for w in state()["windows"]]

    def perform(action_name, **args):
        return rex(
            "-C", client, "do", "-s", session, action_name, "--args", json.dumps(args)
        )

    def terminal_size(block):
        request = json.dumps({"block_id": block, "args": {}})
        return json.loads(
            rex("api", "call", "-s", session, "com.superlogical.terminal.size", request)
        )

    def hover(x_position):
        xtest.fake_input(x, X.MotionNotify, x=x_position, y=160)
        x.sync()

    root = x.screen().root
    pid_atom = x.intern_atom("_NET_WM_PID")

    def visible_windows(atom):
        clients = root.get_full_property(
            x.intern_atom("_NET_CLIENT_LIST"), X.AnyPropertyType
        )
        windows = (
            [x.create_resource_object("window", int(child)) for child in clients.value]
            if clients is not None
            else root.query_tree().children
        )
        for window in windows:
            # An X client can destroy a window between enumeration and a property read.
            try:
                prop = window.get_full_property(atom, X.AnyPropertyType)
                if (
                    prop is not None
                    and window.get_attributes().map_state == X.IsViewable
                ):
                    yield window, prop.value
            except BadWindow:
                continue

    def workspace(*args, endpoint=socket, keep_geometry=False):
        logfile = directory / "desktop.log"
        with logfile.open("wb") as log:
            process = launch(
                [binary, "--socket", endpoint, *args], stdout=log, stderr=log
            )

        def mapped():
            if process.poll() is not None:
                diagnostic = logfile.read_text(errors="replace")
                if any(
                    msg in diagnostic.lower()
                    for msg in (
                        "no supported gpu",
                        "no suitable device",
                        "no compatible adapter",
                        "no vulkan device",
                    )
                ):
                    skip(diagnostic.strip())
                raise AssertionError(
                    f"rexorz exited with {process.returncode}: {diagnostic}"
                )
            return next(
                (w for w, pid in visible_windows(pid_atom) if pid[0] == process.pid),
                None,
            )

        window = until("GPUI window", mapped)
        if not keep_geometry:
            window.configure(x=0, y=0, width=930, height=610)
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()
        return process, window

    def click_left():
        root.warp_pointer(100, 160)
        for kind in (X.ButtonPress, X.ButtonRelease):
            xtest.fake_input(x, kind, 1)
        x.sync()

    def close_window(process, window):
        dismiss_window(window)
        assert process.wait(6) == 0

    def dismiss_window(window):
        window.send_event(
            event.ClientMessage(
                window=window,
                client_type=x.intern_atom("WM_PROTOCOLS"),
                data=(32, [x.intern_atom("WM_DELETE_WINDOW"), X.CurrentTime, 0, 0, 0]),
            )
        )
        x.sync()

    def titled_window(title):
        atom = x.intern_atom("_NET_WM_NAME")
        return next(
            (
                w
                for w, name in visible_windows(atom)
                if name.decode(errors="replace") == title
            ),
            None,
        )

    def new_session_button():
        # The connected empty view paints a solid button around its text.
        area = ImageGrab.grab((390, 285, 540, 370), xdisplay=env["DISPLAY"]).convert(
            "RGB"
        )
        colors = sorted(area.getcolors(area.width * area.height), reverse=True)
        return len(colors) > 1 and colors[1][0] > 900

    left_color = (108, 46, 151)
    right_color = (48, 137, 81)

    def paint(block, color):
        rgb = ";".join(map(str, color))
        rex(
            "send",
            "-s",
            session,
            "-b",
            block,
            f"printf '\\033[48;2;{rgb}m            \\033[0m\\n'\n",
        )

    def painted(color, x_offset):
        img = ImageGrab.grab(
            (x_offset, 0, x_offset + 450, 610), xdisplay=env["DISPLAY"]
        ).convert("RGB")
        return any(
            rgb == color and count > 200
            for count, rgb in img.getcolors(img.width * img.height)
        )

    if mode == "--https-host":
        from https_host import check_https_host

        check_https_host(
            binary,
            directory,
            env,
            launch,
            socket,
            rex,
            x,
            key,
            until,
            skip,
            titled_window,
            read_clipboard,
        )
        return

    if mode == "--login-host":
        from login_host import check_login_host

        return check_login_host(
            directory, env, rex, workspace, x, client_id, key, until, skip
        )

    if mode == "--pairing":
        from pairing import check_pairing

        if not shutil.which("tesseract"):
            skip("install tesseract for the device pairing check")
        return check_pairing(
            binary,
            directory,
            socket,
            env,
            launch,
            rex,
            workspace,
            x,
            key,
            titled_window,
            close_window,
            until,
        )

    if mode == "--server-settings":
        from server_settings import check_server_settings

        if not shutil.which("tesseract"):
            skip("install tesseract for the Server settings check")
        env["REX_RUNTIME_DIR"] = str(directory)
        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        process, window = workspace("--session", session)
        client = until("workspace registration", lambda: client_id(process.pid))
        check_server_settings(
            rex, perform, x, key, titled_window, dismiss_window, until
        )
        close_window(process, window)
        return

    if mode in ("--accessibility", "--milestone-settings", "--program-resume"):
        from accessibility import check_accessibility

        program_resume = None
        if mode == "--program-resume":
            from program_resume import check_program_resume

            def restart():
                rex("server", "stop")
                assert server.wait(timeout=6) == 0
                with (directory / "restarted-server.log").open("wb") as log:
                    launch(server_args, stdout=log, stderr=log)
                until("private Rex restarted", socket.exists)

            def program_resume(find):
                return check_program_resume(
                    directory,
                    rex,
                    workspace,
                    client_id,
                    titled_window,
                    dismiss_window,
                    close_window,
                    find,
                    x,
                    key,
                    restart,
                    until,
                )

        return check_accessibility(
            env,
            rex,
            workspace,
            launch,
            close_window,
            client_id,
            titled_window,
            dismiss_window,
            until,
            skip,
            milestone=mode == "--milestone-settings",
            program_resume=program_resume,
        )

    if mode == "--layout-animation":
        from layout_frames import check_layout_frames
        from prior_actions import Workspace

        env["REXORZ_TRACE_ANIMATIONS"] = "1"
        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until("animation workspace connected", lambda: client_id(process.pid))
        fixture = Workspace(
            directory,
            rex,
            session,
            client,
            process,
            window,
            x,
            key,
            until,
            read_clipboard,
            dismiss_window,
            titled_window,
        )
        perform("client.setting.interface.app_icon.show_app_icon", value="dockOnly")
        check_layout_frames(fixture, check_idle=True)
        close_window(process, window)
        return

    if mode == "--project-switcher":
        from project_switcher import check_project_switcher

        if not shutil.which("tesseract"):
            skip("install tesseract for the project switcher check")
        return check_project_switcher(
            directory, rex, workspace, close_window, x, client_id, key, until
        )

    if mode == "--block-renderers":
        from block_renderers import check_browser_filter, check_tunnel_renderer

        if not shutil.which("tesseract"):
            skip("install tesseract for the tunnel pane check")
        if json.loads(rex("api", "call", "server.version"))["api_revision"] >= 64:
            session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
            check_browser_filter(
                directory, rex, session, workspace, close_window, key, until, x
            )
        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        return check_tunnel_renderer(
            directory, rex, session, workspace, close_window, x, until
        )

    if mode == "--inline-images":
        from inline_images import check_inline_images

        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        check_inline_images(
            directory, rex, session, workspace, close_window, painted, until
        )
        return

    if mode == "--terminal-browser":
        from terminal_browser import check_terminal_browser

        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        process, window = workspace("--session", session)
        client = until(
            "browser fixture workspace registered", lambda: client_id(process.pid)
        )
        check_terminal_browser(directory, perform, view, x, key, window, until)
        close_window(process, window)
        return

    if mode == "--custom-actions":
        from custom_actions import exercise as exercise_custom

        session = json.loads(
            rex(
                "new",
                "--json",
                "--shell=none",
                "--",
                "/bin/bash",
                "--noprofile",
                "--norc",
                "-c",
                'while IFS= read -er -p "draft> " line; do printf "SUBMITTED %s\\n" "$line"; done',
            )
        )["session_id"]
        process, window = workspace("--session", session)
        client = until("custom-action keymap connected", lambda: client_id(process.pid))
        exercise_custom(rex, client, session, key, until)
        close_window(process, window)
        return
    if mode == "--scratchpads":
        from scratchpads import check_scratchpads

        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        return check_scratchpads(
            rex, session, workspace, close_window, client_id, key, until
        )

    if mode == "--clipboard":
        from clipboard import check_clipboard, prepare_copy_override

        prepare_copy_override()
        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        process, window = workspace("--session", session)
        until("clipboard workspace registered", lambda: client_id(process.pid))
        check_clipboard(directory, rex, session, window, x, until)
        close_window(process, window)
        return

    if mode == "--tab-status":
        from tab_status import check_tab_status, prepare_tab_status

        if not shutil.which("tesseract"):
            skip("install tesseract for the native tab status check")
        prepare_tab_status(directory)
        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        process, window = workspace("--session", session)
        client = until("tab status client connected", lambda: client_id(process.pid))
        check_tab_status(rex, session, view, x, until, titled_window, dismiss_window)
        active = view()["focused_block_id"]
        close_window(process, window)
        assert view()["focused_block_id"] == active
        process, _ = workspace("--session", session)
        client = until("reopened workspace connected", lambda: client_id(process.pid))
        until(
            "reopened workspace ready",
            lambda: "client.window.close" in rex("-C", client, "actions", "--json"),
        )
        perform("client.window.close")
        assert process.wait(6) == 0
        assert view()["focused_block_id"] == active
        return

    if mode == "--tab-controls":
        from tab_controls import (
            check_session_reorder,
            check_tab_closes,
            check_tab_controls,
        )

        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        process, window = workspace("--session", session)
        client = until("tab controls client connected", lambda: client_id(process.pid))
        check_tab_controls(window, x, perform, view, order, key, terminal_size, until)
        check_session_reorder(window, x, rex, perform, view, key, until)
        close_window(process, window)
        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        process, window = workspace("--session", session)
        client = until("tab close client connected", lambda: client_id(process.pid))
        check_tab_closes(
            window,
            x,
            rex,
            session,
            client,
            perform,
            view,
            order,
            key,
            until,
            workspace,
            close_window,
            dismiss_window,
            paint,
            painted,
        )
        close_window(process, window)
        return

    if mode == "--cold-tabs":
        from cold_tabs import check_cold_tabs, relay

        session = json.loads(rex("new", "--json", "--shell=none", "--", "/bin/sh"))[
            "session_id"
        ]
        for name in ("second", "third"):
            rex(
                "window",
                "new",
                "-s",
                session,
                name,
                "--focus=false",
                "--shell=none",
                "--",
                "/bin/sh",
            )
        endpoint, gate = relay(directory, socket, cleanup)
        process, window = workspace("--session", session, endpoint=endpoint)
        check_cold_tabs(gate, state()["windows"], key, paint, painted, until)
        close_window(process, window)
        return

    if mode == "--tab-cache":
        from tab_cache import check_tab_cache

        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until("tab workspace connected", lambda: client_id(process.pid))
        check_tab_cache(
            process, perform, view, terminal_size, key, paint, painted, until
        )
        close_window(process, window)
        return

    if mode == "--sidebar-layout":
        from sidebar_layout import check_sidebar_layout

        if not shutil.which("tesseract"):
            skip("install tesseract for the native Sessions layout check")
        return check_sidebar_layout(
            directory, rex, workspace, close_window, x, until, key
        )

    if mode == "--context-menus":
        from context_menus import check_context_menus

        if not shutil.which("tesseract"):
            skip("install tesseract for the native right-click menu check")
        return check_context_menus(
            directory, rex, workspace, close_window, x, key, until, read_clipboard
        )

    if mode == "--toolbar-layout":
        from appearance_options import check_toolbar_edges

        if not shutil.which("tesseract"):
            skip("install tesseract for the native toolbar check")
        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        prefs_path = directory / "rexorz" / "preferences.json"
        prefs_path.parent.mkdir(exist_ok=True)
        prefs_path.write_text(
            json.dumps(
                {
                    "sidebar_visible": False,
                    "options": {"client.setting.interface.animation.style": "off"},
                }
            )
        )
        process, window = workspace("--session", session)
        client = until("toolbar workspace client", lambda: client_id(process.pid))
        check_toolbar_edges(
            perform,
            view,
            terminal_size,
            view()["focused_block_id"],
            window,
            x,
            key,
            until,
            titled_window,
            dismiss_window,
        )
        close_window(process, window)
        return

    if mode == "--sidebar-resize":
        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        prefs_path = directory / "rexorz" / "preferences.json"
        prefs_path.parent.mkdir(exist_ok=True)
        prefs = {"options": {"client.setting.interface.animation.style": "off"}}
        saved_width = 172
        for side, delta in (("left", 96), ("right", -56)):
            prefs["toolbar_layout"] = side
            prefs["sidebar_visible"] = False
            prefs_path.write_text(json.dumps(prefs))
            process, window = workspace("--session", session)
            client = until(
                "sidebar resize client", lambda process=process: client_id(process.pid)
            )
            block = view()["focused_block_id"]
            full = until(
                "hidden sidebar leaves full terminal width",
                lambda block=block: (cols := terminal_size(block)["columns"]) > 97
                and cols,
            )
            if side == "right":
                perform("client.sidebar.activity.toggle")
            else:
                perform("client.sidebar.toggle")
            start = until(
                "visible sidebar consumes terminal columns",
                lambda block=block, full=full: (cols := terminal_size(block)["columns"])
                < full
                and cols,
            )
            origin = root.translate_coords(window, 0, 0)
            boundary = 42 + 4 + saved_width
            if side == "right":
                boundary = window.get_geometry().width - boundary
            target = origin.x + boundary + (delta if side == "left" else -delta)
            y = origin.y + 140
            xtest.fake_input(x, X.MotionNotify, x=origin.x + boundary, y=y)
            xtest.fake_input(x, X.ButtonPress, 1)
            x.sync()
            try:
                xtest.fake_input(x, X.MotionNotify, x=target, y=y)
                x.sync()
                until(
                    "terminal columns follow the drag before release",
                    lambda block=block, delta=delta, start=start: (
                        terminal_size(block)["columns"] - start
                    )
                    * delta
                    < 0,
                )
                assert (
                    json.loads(prefs_path.read_text()).get("sidebar_width", 172)
                    == saved_width
                )
            finally:
                xtest.fake_input(x, X.ButtonRelease, 1)
                x.sync()
            saved_width += delta
            prefs = until(
                "sidebar width saved on release",
                lambda saved_width=saved_width: (
                    data := json.loads(prefs_path.read_text())
                ).get("sidebar_width")
                == saved_width
                and data,
            )
            assert window.get_geometry().width == 930
            close_window(process, window)
        return

    if mode == "--benchmark-drag":
        from drag_performance import check_drag_performance

        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        process, window = workspace("--session", session)
        until("drag benchmark client registered", lambda: client_id(process.pid))
        return check_drag_performance(rex, session, window, x, directory, until)

    if mode == "--pane-drag":
        from pane_drag import check_pane_drag

        session = json.loads(rex("new", "--json"))["session_id"]
        check_pane_drag(
            rex,
            session,
            view,
            x,
            workspace,
            close_window,
            paint,
            painted,
            until,
            state,
            dismiss_window,
            lambda: visible_windows(pid_atom),
        )
        return

    if mode == "--bash-resize":
        from bash_resize import check_bash_sessions

        session = json.loads(
            rex(
                "new",
                "--json",
                "--shell=none",
                "--",
                bash,
                "--noprofile",
                "--rcfile",
                str(directory / ".bashrc"),
                "-i",
            )
        )["session_id"]
        block = view()["focused_block_id"]
        rex("split", "-s", session, "--split=right", "--shell=none", "--", "/bin/sh")
        process, window = workspace("--session", session)
        client = until("Bash workspace registered", lambda: client_id(process.pid))
        check_bash_sessions(
            rex, session, block, x, view, perform, read_clipboard, directory, until
        )
        close_window(process, window)
        return

    if mode == "--window-surfaces":
        from window_surfaces import check_window_surfaces, prepare_client_decorations

        prepare_client_decorations(x, cleanup)
        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until(
            "window surface workspace registration", lambda: client_id(process.pid)
        )
        check_window_surfaces(perform, window, x, titled_window, dismiss_window, until)
        close_window(process, window)
        return

    if mode == "--agent-settings":
        from agent_settings import check_agent_settings

        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until(
            "settings API workspace registration", lambda: client_id(process.pid)
        )
        advertised = json.loads(rex("-C", client, "actions", "--json"))["actions"]
        check_agent_settings(directory, perform, advertised)
        close_window(process, window)
        return

    if mode in ("--files", "--rex-open", "--prior-server-actions"):
        launch(
            [
                sys.executable,
                "-B",
                str(Path(__file__).with_name("file_actions.py")),
                "--portal",
                str(directory),
            ]
        )
        until("private desktop file portal", (directory / "portal-ready").exists)

    if mode in ("--files", "--rex-open"):
        from file_actions import check_files, check_rex_open

        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until("file workspace connected", lambda: client_id(process.pid))
        if mode == "--rex-open":
            version = json.loads(rex("api", "call", "server.version"))
            if version.get("api_revision", 0) < 29:
                skip("rex open requires Rex Server Preview 26")
            check_rex_open(
                directory, rex, client, session, view()["focused_block_id"], until
            )
            close_window(process, window)
            return
        with (
            Path(__file__).resolve().parents[2] / "tests/fixtures/mac-parity.tsv"
        ).open() as source:
            documented = {
                r["id"]
                for r in csv.DictReader(source, delimiter="\t")
                if r["kind"] in {"action", "linux-action"}
                and r["linux_action"] == "registered"
            }
        advertised = {
            a["name"]
            for a in json.loads(rex("-C", client, "actions", "--json"))["actions"]
            if a["kind"] == "client"
        }
        from agent_settings import REQUIRED_ACTIONS

        expected = (
            documented
            | REQUIRED_ACTIONS
            | {
                "pane.download",
                "client.scratchpad.toggle",
                "client.host.discover",
                "client.browser.open",
                "rexorz.browser.split",
                "session.new.with_layout",
                "session.layout.save_current",
                "client.custom_action.run",
                "rexorz.settings.custom_actions",
                "client.setting.remote_hosts.background_panes.warm",
                "client.host.open_in_new_window",
                "client.url.open",
            }
        )
        expected.update(json.loads(perform("client.settings.get"))["values"])
        assert advertised == expected, (expected - advertised, advertised - expected)
        check_files(
            directory,
            rex,
            perform,
            session,
            view,
            key,
            x,
            window,
            titled_window,
            dismiss_window,
            until,
        )
        close_window(process, window)
        return

    if mode in ("--responsiveness", "--benchmark-local"):
        from responsiveness import check_responsiveness

        session = json.loads(
            rex("new", "--json", "--window", "Alpha", "--", "/bin/sh")
        )["session_id"]
        process, window = workspace("--session", session)
        check_responsiveness(
            rex,
            session,
            x,
            key,
            until,
            extended=mode == "--benchmark-local",
            desktop_pid=process.pid,
        )
        close_window(process, window)
        return

    if mode == "--focus-click":
        from focus_click import check_focus_click

        check_focus_click(directory, rex, workspace, close_window, x, key, until)
        return

    if mode == "--terminal-pointer":
        from terminal_pointer import check_terminal_pointer

        for executable in ("less", "xclip"):
            if not shutil.which(executable):
                skip(f"install {executable} for the terminal pointer test")
        check_terminal_pointer(directory, rex, workspace, close_window, x, key, until)
        return

    if mode == "--local-link":
        from terminal_links import browser_binary, check_local_link

        if not browser_binary():
            skip("install Chromium or Google Chrome for the browser link test")
        launch(
            [
                sys.executable,
                "-B",
                str(Path(__file__).with_name("file_actions.py")),
                "--portal",
                str(directory),
            ]
        )
        until("private desktop portal", (directory / "portal-ready").exists)
        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        until("local workspace registration", lambda: client_id(process.pid))
        check_local_link(directory, rex, session, window, x, until)
        close_window(process, window)
        return

    if mode and mode.startswith("--prior-"):
        from prior_actions import check_prior

        if mode in (
            "--prior-settings",
            "--prior-lua-prompts",
            "--prior-server-actions",
        ) and not shutil.which("tesseract"):
            skip("install tesseract for native settings control checks")
        if mode == "--prior-fullscreen":
            if not shutil.which("openbox"):
                skip("install openbox for the fullscreen check")
            wm = launch(["openbox"], stdout=subprocess.DEVNULL)

            def manager_ready():
                if wm.poll() is not None:
                    raise AssertionError("Openbox exited before managing the display")
                return (
                    root.get_full_property(
                        x.intern_atom("_NET_CLIENT_LIST"), X.AnyPropertyType
                    )
                    is not None
                )

            until("EWMH window manager", manager_ready)
        session = json.loads(rex("new", "prior-main", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until("workspace registration", lambda: client_id(process.pid))
        check_prior(
            mode,
            directory,
            rex,
            session,
            client,
            process,
            window,
            x,
            key,
            until,
            read_clipboard,
            dismiss_window,
            titled_window,
        )
        return

    if mode in ("--settings-navigation", "--settings-effects"):
        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until("workspace registration", lambda: client_id(process.pid))
        if mode == "--settings-navigation":
            from settings_navigation import check_settings_navigation

            if not shutil.which("tesseract"):
                skip("install tesseract for native settings navigation checks")
            # Registration precedes delivery of the workspace's configured shortcuts.
            # A visible terminal confirms that the UI has applied its Connected update.
            paint(view()["focused_block_id"], left_color)
            until(
                "workspace terminal visible before Settings shortcut",
                lambda: painted(left_color, 0),
            )
            check_settings_navigation(
                directory, perform, x, key, titled_window, dismiss_window, until
            )
        else:
            from appearance_options import check_theme_color
            from settings_effects import check_settings_effects

            check_theme_color(
                directory,
                perform,
                rex,
                client,
                session,
                painted,
                until,
                key,
                titled_window,
                dismiss_window,
                window,
            )
            check_settings_effects(directory, perform, rex, session, view, key, until)
        close_window(process, window)
        return

    if mode == "--render-options":
        from render_options import check_render_options

        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until("rendering fixture connection", lambda: client_id(process.pid))
        check_render_options(
            directory, rex, perform, session, view, x, key, until, read_clipboard
        )
        close_window(process, window)
        return

    if mode == "--terminal-progress":
        from terminal_progress import check_terminal_progress

        session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
        prefs_path = directory / "rexorz" / "preferences.json"
        prefs_path.parent.mkdir(exist_ok=True)
        prefs_path.write_text(
            json.dumps(
                {
                    "appearance": "dark",
                    "sidebar_visible": False,
                    "options": {"client.setting.interface.animation.style": "off"},
                }
            )
        )
        process, window = workspace("--session", session)
        client = until("progress workspace connected", lambda: client_id(process.pid))
        check_terminal_progress(rex, perform, session, view, terminal_size, key, until)
        close_window(process, window)
        return

    if mode == "--activity-audio":
        from activity_audio import prepare_audio, check_audio

        prepare_audio(directory, env, launch, until)
        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until("sound fixture connection", lambda: client_id(process.pid))
        check_audio(
            directory, launch, perform, rex, session, view()["focused_block_id"], until
        )
        close_window(process, window)
        return

    if mode == "--activity":
        from activity import (
            check_activity,
            check_reopened,
            check_alert_after_close,
            install_recorders,
        )

        install_recorders(directory, env, launch, until)
        session = json.loads(rex("new", "--json"))["session_id"]
        process, window = workspace("--session", session)
        client = until("activity workspace connection", lambda: client_id(process.pid))
        previous = check_activity(
            directory,
            rex,
            perform,
            client,
            session,
            view,
            window,
            x,
            key,
            until,
            read_clipboard,
        )
        close_window(process, window)
        process, window = workspace("--session", previous[0])
        client = until("reopened activity workspace", lambda: client_id(process.pid))
        check_reopened(directory, rex, client, session, previous, x, until)

        # Advance the old control stream, then replace this disposable server at
        # the same socket. A newly connected viewer receives small event numbers.
        rex(
            "send",
            "-s",
            previous[0],
            "i=0; while [ $i -lt 100 ]; do "
            "printf '\\033]2;step%s\\007' \"$i\"; i=$((i+1)); done; "
            "printf '\\033]9;BeforeReconnect\\007'\n",
        )
        events = directory / "activity-events"
        until(
            "notification before reconnect",
            lambda: "BeforeReconnect" in events.read_text(),
        )
        server.terminate()
        server.wait(timeout=5)
        with (directory / "replacement.log").open("wb") as log:
            launch(server.args, stdout=log, stderr=log)
        until("replacement server socket", socket.exists)
        new_session = json.loads(rex("new", "--json"))["session_id"]
        reconnected = until(
            "same workspace reconnected", lambda: client_id(process.pid)
        )
        new_block = json.loads(rex("api", "call", "-s", new_session, "session.view"))[
            "windows"
        ][0]["focused_block_id"]

        def new_pane_ready():
            try:
                rex("-C", reconnected, "do", "-s", new_session, "pane.copy_id")
                return read_clipboard(x) == new_block
            except subprocess.CalledProcessError:
                return False

        until("workspace attached to replacement terminal", new_pane_ready)
        rex("send", "-s", new_session, "printf '\\033]9;AfterReconnect\\007'\n")
        until(
            "first notification after reconnect",
            lambda: "AfterReconnect" in events.read_text(),
        )
        check_alert_after_close(
            directory, rex, reconnected, new_session, x, until, read_clipboard
        )
        assert process.wait(6) == 0
        return

    if mode not in (None, "--reopen"):
        raise ValueError(f"no desktop scenario implements {mode}")
    process, window = workspace()
    until("workspace connection", lambda: client_id(process.pid))
    until("enabled New Session button", new_session_button)
    assert not json.loads(rex("ls", "--json"))["sessions"]
    key("Super_L", "Shift_L", "n")
    sessions = until(
        "new session from GUI", lambda: json.loads(rex("ls", "--json"))["sessions"]
    )
    session = sessions[0]["session_id"]
    first = view()["focused_block_id"]
    paint(first, left_color)
    until("live terminal pixels", lambda: painted(left_color, 0))
    print("PASS action session.new", flush=True)
    key("Super_L", "d")
    second = until(
        "right split",
        lambda: next(
            (
                b["block_id"]
                for b in view()["layers"][0]["blocks"]
                if b["block_id"] != first
            ),
            None,
        ),
    )
    until("right pane focused", lambda: view()["focused_block_id"] == second)
    paint(second, right_color)
    until("right-hand terminal rendered", lambda: painted(right_color, 465))
    click_left()
    until("left pane focused", lambda: view()["focused_block_id"] == first)
    for char in "proof":
        key(char)
    until(
        "keys reached left PTY",
        lambda: "proof" in rex("capture", "--trim", "-s", session, "-b", first),
    )
    assert "proof" not in rex("capture", "--trim", "-s", session, "-b", second)
    if mode == "--reopen":
        from restore import check_restore

        client = until("registered workspace", lambda: client_id(process.pid))
        perform("client.setting.interface.active_panes.fade", value="off")
        until(
            "both reference swatches",
            lambda: painted(left_color, 0) and painted(right_color, 465),
        )
        for attempt in range(1, 25):
            close_window(process, window)
            process, window = workspace("--session", session)
            # No input or synthetic Expose after mapping. Both native terminal
            # surfaces must present the retained ANSI colors on their own.
            until(
                f"both live panes after reopening {attempt}",
                lambda: painted(left_color, 0) and painted(right_color, 465),
            )
        close_window(process, window)
        check_restore(rex, session, workspace, close_window, client_id, until)
        return
    close_window(process, window)
    process, window = workspace("--session", session)
    until("live pane after reopening", lambda: painted(left_color, 0))
    assert {b["block_id"] for b in view()["layers"][0]["blocks"]} == {first, second}
    client = until("reconnected GUI client ID", lambda: client_id(process.pid))
    original_tab = view()["window_id"]

    catalog = Path(__file__).resolve().parents[2] / "tests/fixtures/mac-parity.tsv"
    with catalog.open() as source:
        ledger = {
            row["id"]: row["linux_action"]
            for row in csv.DictReader(source, delimiter="\t")
            if row["kind"] == "action"
        }
    registered = {action for action, status in ledger.items() if status == "registered"}
    advertised = {
        a["name"]: a
        for a in json.loads(rex("-C", client, "actions", "--json"))["actions"]
    }
    documented = {
        name
        for name, spec in advertised.items()
        if spec["kind"] == "client" and name in ledger
    }
    assert registered and registered == documented, sorted(registered ^ documented)
    move_args = advertised["client.tab.move"]["args"]
    assert move_args["required"] == ["direction"] and set(move_args["properties"]) == {
        "direction"
    }, move_args

    perform("client.config.copy_path")
    assert read_clipboard(x) == str(config)
    perform("client.version.copy")
    version = json.loads(rex("api", "call", "server.version"))["rex_version"]
    copied = read_clipboard(x)
    assert version in copied and "Rexorz" in copied, copied
    perform("client.debug.copy")
    report = read_clipboard(x)
    assert report.startswith(copied + "\n"), report
    details = dict(line.split(": ", 1) for line in report.splitlines() if ": " in line)
    assert details["Transport"] == "Unix socket" and details["Server started"], details
    assert int(details["Server process ID"]) == server.pid, details
    assert (
        details["Windows in selected session"] == "1"
        and details["Panes in selected session"] == "2"
    ), details
    perform("client.diagnostics")
    diagnostics = until(
        "Rexorz Diagnostics window", lambda: titled_window("Rexorz Diagnostics")
    )
    dismiss_window(diagnostics)
    until("diagnostics closed", lambda: not titled_window("Rexorz Diagnostics"))
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()

    check_extended_palettes(perform, rex, session, first, painted, until)
    check_appearance_options(perform, rex, session, first, painted, until, directory, x)
    check_sidebar_width_and_motion(perform, terminal_size, first, window, until)
    check_border_motion(perform, rex, session, first, window, until)
    size = terminal_size(first)
    perform("client.setting.interface.pane_padding.horizontal", value=42)
    until(
        "horizontal padding reduced PTY columns",
        lambda: terminal_size(first)["columns"] < size["columns"],
    )
    perform("client.setting.interface.pane_padding.vertical")
    key("3")
    key("8")
    key("Return")
    until(
        "vertical padding reduced PTY rows",
        lambda: terminal_size(first)["rows"] < size["rows"],
    )
    hover(710)
    perform("pane.copy_id")
    assert read_clipboard(x) == first
    hover(100)
    perform("client.setting.interface.splits_focus.focus_follows_mouse", value=True)
    hover(710)
    until("hover focused right pane", lambda: view()["focused_block_id"] == second)
    hover(100)
    until("hover focused left pane", lambda: view()["focused_block_id"] == first)

    # A real config reload changes keyboard routing in the open window.
    config.write_text('rex.bind("ctrl+g", "client.tab.new")\n')
    perform("client.config.reload")
    key("Control_L", "g")
    until("reloaded binding created a tab", lambda: len(order()) == 2)
    other = view()["window_id"]
    assert other != original_tab
    perform("client.tab.move.backward")
    until("backward reorder on server", lambda: order() == [other, original_tab])
    perform("client.tab.move.forward")
    until("forward reorder on server", lambda: order() == [original_tab, other])
    perform("client.tab.move", direction="backward")
    until("generic tab move", lambda: order() == [other, original_tab])
    perform("client.tab.move", direction="forward")
    until("generic tab move restored order", lambda: order() == [original_tab, other])
    assert view()["window_id"] == other

    # Separate the OSC 133 prompt rows by more than one screen of terminal output.
    colors = [(117, 32, 65), (57, 126, 156), (90, 147, 47)]
    transcript = directory / "prompt-history"
    history = ""
    for color in colors:
        rgb = ";".join(map(str, color))
        history += f"\x1b]133;A\a\x1b[48;2;{rgb}m                \x1b[0m\x1b]133;B\a\n"
        if color != colors[-1]:
            history += "\x1b]133;C\a" + "output\n" * 70 + "\x1b]133;D;0\a"
    transcript.write_text(history)
    terminal = view()["focused_block_id"]
    rex("send", "-s", session, "-b", terminal, f"cat {shlex.quote(str(transcript))}\n")
    until("live prompt marker", lambda: painted(colors[2], 0))
    key("Super_L", "Up")
    until("previous prompt via shortcut", lambda: painted(colors[1], 0))
    perform("client.prompt.previous")
    until("first historic OSC 133 marker", lambda: painted(colors[0], 0))
    perform("client.prompt.next")
    until("next historic OSC 133 marker", lambda: painted(colors[1], 0))

    # Capture actual PTY bytes for the named action and the five standard bindings.
    ready = directory / "raw-ready"
    received = directory / "raw-input"
    expected = b"\x0c\x01\x1bb\x1bf\x05\x15"
    command = (
        f"stty raw -echo && touch {shlex.quote(str(ready))} && "
        f"dd bs=1 count={len(expected)} of={shlex.quote(str(received))} 2>/dev/null; stty sane\n"
    )
    rex("send", "-s", session, "-b", terminal, command)
    until("raw input reader", ready.exists)
    perform("pane.send_key", key="ctrl+l")
    # Queue physical-key and modifier releases together. Losing the first release
    # makes the next binding on the same arrow look like keyboard auto-repeat.
    key("Super_L", "Left", grouped_releases=True)
    key("Alt_L", "Left", grouped_releases=True)
    key("Alt_L", "Right", grouped_releases=True)
    key("Super_L", "Right", grouped_releases=True)
    key("Super_L", "BackSpace", grouped_releases=True)
    until(
        "all terminal key events",
        lambda: received.exists() and received.stat().st_size >= len(expected),
    )
    assert received.read_bytes() == expected, received.read_bytes()

    config.write_text("this isn't valid Lua!\n")
    try:
        perform("client.config.reload")
    except subprocess.CalledProcessError as error:
        assert error.output.strip()
    else:
        raise AssertionError("invalid configuration was accepted")

    def dismiss_notice():
        try:
            perform("client.notice.dismiss")
            return True
        except subprocess.CalledProcessError as error:
            if "unavailable" not in error.output.lower():
                raise
            return False

    until("visible configuration error notice", dismiss_notice)
    expect_refusal(lambda: perform("client.notice.dismiss"))
    key("Control_L", "g")
    until("last valid shortcut still active", lambda: len(order()) == 3)
    perform("client.tab.close")
    until("temporary third tab closed", lambda: order() == [original_tab, other])
    perform("client.tab.goto", index=1)
    until("original tab active", lambda: view()["window_id"] == original_tab)
    close_window(process, window)

    process, window = workspace("--session", session, "--read-only")
    client = until("read-only GUI client ID", lambda: client_id(process.pid))
    until("observer rendered selected left pane", lambda: painted(left_color, 0))
    expect_refusal(lambda: perform("client.tab.move.forward"))
    expect_refusal(lambda: perform("pane.send_key", key="q"))
    assert order() == [original_tab, other]
    hover(710)

    def observer_selected_right():
        perform("pane.copy_id")
        return read_clipboard(x) == second

    until("hover selected right pane locally in observer", observer_selected_right)
    assert view()["focused_block_id"] == first
    hover(100)
    close_window(process, window)

    process, window = workspace("--session", session)
    client = until("interactive GUI client ID", lambda: client_id(process.pid))
    until("interactive left pane restored", lambda: painted(left_color, 0))
    check_host_actions(
        binary,
        directory,
        perform,
        rex,
        session,
        x,
        window,
        titled_window,
        dismiss_window,
        until,
    )
    check_layout_actions(perform, rex, session, state, view, key, until)
    check_setup_actions(
        rex, client, session, directory, window, x, key, read_clipboard, until
    )
    check_restart(perform, rex, config, window, x, until)
    close_window(process, window)


if __name__ == "__main__":
    private = sys.argv[1:2] == ["--private-display"]
    modes = sys.argv[4:] if private else sys.argv[2:]
    modes_available = (
        *WORKSPACE_MODES,
        "agent-settings",
        "window-surfaces",
        "terminal-browser",
        "tab-status",
        "login-host",
        "benchmark-local",
        "benchmark-ssh",
        "benchmark-drag",
        "benchmark-drag-ssh",
    )
    if not private:
        modes_available += ("benchmark-ssh-30ms", "benchmark-drag-ssh-30ms")
    allowed = [["--" + name] for name in modes_available] + [[]]
    if not private:
        allowed.append(["--prior"])
    if (
        modes not in allowed
        or (private and len(sys.argv) < 4)
        or (not private and sys.argv[1:2] and sys.argv[1].startswith("-"))
    ):
        sys.exit(
            "Usage: workspace.py [BINARY [--prior | --"
            + " | --".join(modes_available)
            + "]]"
        )
    if len(sys.argv) in (4, 5) and sys.argv[1] == "--private-display":
        with ExitStack() as stack:
            exercise(
                Path(sys.argv[2]),
                Path(sys.argv[3]),
                stack,
                next(iter(sys.argv[4:]), None),
            )
        mode = sys.argv[4] if len(sys.argv) == 5 else None
        if mode == "--files":
            print(
                "PASS: supported action catalog and native file, photo, preview and URL actions"
            )
        elif mode == "--activity":
            print("PASS: native activity actions and notifications")
        elif mode:
            print(f"PASS: {mode} native actions")
        else:
            print(
                "PASS: native workspace, clipboard, diagnostics, settings, config reload, tab ordering and PTY actions"
            )
        sys.exit(0)

    binary = (
        Path(sys.argv[1])
        if len(sys.argv) > 1
        else Path(__file__).resolve().parents[2] / "target/release/rexorz"
    ).resolve()
    if sys.argv[2:] == ["--prior"]:
        for section in PRIOR_SECTIONS:
            subprocess.run(
                [sys.executable, "-B", __file__, binary, "--prior-" + section],
                check=True,
            )
        sys.exit(0)

    for name in ("xvfb-run", "Xvfb", "xauth", "rex", "dbus-run-session"):
        if not shutil.which(name):
            skip(f"install {name}")
    if not binary.is_file():
        skip(f"build the desktop executable at {binary}")
    if not features.check("xcb"):
        skip("Pillow requires XCB screen capture")
    with tempfile.TemporaryDirectory(prefix="rexorz-test-") as tmp:
        env = {
            k: os.environ[k]
            for k in (
                "PATH",
                "LANG",
                "LD_LIBRARY_PATH",
                "XDG_DATA_DIRS",
                "VK_DRIVER_FILES",
                "VK_ICD_FILENAMES",
                "REX_AUDIT_ACTIONS",
                "REX_DESKTOP_ARTIFACTS",
                "REX_TEST_LOGIN_SERVER",
            )
            if k in os.environ
        }
        env.update(
            HOME=tmp,
            XDG_RUNTIME_DIR=tmp,
            XDG_CONFIG_HOME=tmp,
            XDG_CACHE_HOME=tmp,
            XDG_STATE_HOME=tmp,
            SHELL="/bin/sh",
            REX_RUNTIME_DIR=tmp,
        )
        dimensions = "1024x768"
        command = [
            "xvfb-run",
            "-n",
            str(500 + os.getpid() % 30000),
            "-a",
            "-s",
            f"-screen 0 {dimensions}x24 -nolisten tcp",
            "dbus-run-session",
            "--",
            sys.executable,
            "-B",
            str(Path(__file__).resolve()),
            "--private-display",
            binary,
            tmp,
            *sys.argv[2:],
        ]
        if sys.argv[2:] in (["--benchmark-ssh-30ms"], ["--benchmark-drag-ssh-30ms"]):
            from ssh_forward import delayed_ssh_command

            command[-1] = command[-1].removesuffix("-30ms")
            command = delayed_ssh_command(command, skip)
        result = subprocess.run(command, env=env)
        wait_for_unmount(tmp)
        sys.exit(result.returncode)
