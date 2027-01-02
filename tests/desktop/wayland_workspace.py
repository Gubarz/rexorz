"""Live Sway workspace checks shared with presence.py --wayland --workspace."""

import json
import shlex
import socket
import subprocess
import time
from Xlib import X, XK
from Xlib.ext import xtest
from urllib.parse import urlsplit

from prior_actions import cells
from setup_actions import check_native_setup_actions
from workspace import until


def check_wayland_workspace(
    home, rex, session, client, perform, all_windows, pid, original, seat
):
    def windows():
        return [
            w
            for w in all_windows()
            if w.get("pid") == pid and w.get("shell") == "xdg_shell"
        ]

    def sway(command):
        subprocess.run(["swaymsg", "-q", command], check=True)

    root = seat.screen().root

    def output():
        return next(
            (
                w
                for w in root.query_tree().children
                if w.get_attributes().map_state == X.IsViewable
                and w.get_geometry().width >= 700
            ),
            None,
        )

    output_window = until("nested compositor seat", output)
    output_window.set_input_focus(X.RevertToParent, X.CurrentTime)
    seat.sync()

    def key(*names):
        codes = [seat.keysym_to_keycode(XK.string_to_keysym(n)) for n in names]
        assert all(codes), names
        for state, values in [(X.KeyPress, codes), (X.KeyRelease, reversed(codes))]:
            for code in values:
                xtest.fake_input(seat, state, code)
                seat.sync()
                time.sleep(0.01)

    def focus(window):
        sway(f"[con_id={window['id']}] focus")
        # A real seat serial on the target surface is required for clipboard ownership.
        time.sleep(0.3)
        output_window.configure(stack_mode=X.Above)
        output_window.set_input_focus(X.RevertToParent, X.CurrentTime)
        place = window["rect"]
        output_window.warp_pointer(
            place["x"] + place["width"] // 2,
            place["y"] + min(150, place["height"] // 2),
        )
        seat.sync()
        for event in (X.ButtonPress, X.ButtonRelease):
            xtest.fake_input(seat, event, 1)
        seat.sync()
        key("Control_L")
        time.sleep(0.15)

    def close(window):
        sway(f"[con_id={window['id']}] kill")
        until(
            "closed Wayland surface",
            lambda: all(w["id"] != window["id"] for w in windows()),
        )

    def clipboard():
        def read():
            try:
                return subprocess.check_output(
                    ["wl-paste", "--no-newline"],
                    text=True,
                    stderr=subprocess.DEVNULL,
                    timeout=1,
                )
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                return None

        return until("Wayland clipboard", read)

    def view():
        return json.loads(rex("api", "call", "-s", session, "session.view"))

    assert original["shell"] == "xdg_shell"
    focus(original)
    perform("client.version.copy")
    version = json.loads(rex("api", "call", "server.version"))["rex_version"]
    assert version in clipboard()
    perform("client.debug.copy")
    report = clipboard()
    server_pid = json.loads(rex("api", "call", "server.status"))["pid"]
    assert f"Server process ID: {server_pid}" in report and "Wayland" in report
    perform("client.diagnostics")
    close(
        until(
            "Rexorz Diagnostics",
            lambda: next(
                (w for w in windows() if w["name"] == "Rexorz Diagnostics"), None
            ),
        )
    )

    for id, val in [
        ("client.setting.remote_hosts.ssh.custom_path", str(home / "agent")),
        ("client.setting.remote_hosts.ssh.agent", "Custom"),
        ("client.setting.remote_hosts.ssh.agent", "System"),
    ]:
        perform(id, value=val)
        assert (
            json.loads((home / "rexorz/preferences.json").read_text())["options"][id]
            == val
        )
    perform("client.pair_device")
    pair = until(
        "Pair Device",
        lambda: next((w for w in windows() if w["name"] == "Pair Device"), None),
    )
    focus(pair)
    key("Escape")
    until(
        "Escape closes the Wayland pairing window",
        lambda: all(w["id"] != pair["id"] for w in windows()),
    )
    previous = {w["id"] for w in windows()}
    created = json.loads(perform("session.new.on_host", local=True))["session_id"]
    assert created != session and any(
        s["session_id"] == created for s in json.loads(rex("ls", "--json"))["sessions"]
    )

    def shows_session(target):
        try:
            rex("-C", client, "do", "-s", target, "session.refresh")
        except subprocess.CalledProcessError:
            return False
        return True

    until(
        "new session selected in the existing Wayland surface",
        lambda: shows_session(created),
    )
    assert {w["id"] for w in windows()} == previous
    rex("kill", created)
    until("original Wayland session is selected again", lambda: shows_session(session))
    with socket.socket() as target:
        target.bind(("127.0.0.1", 0))
        target.listen()
        target.settimeout(3)
        target_port = target.getsockname()[1]
        with socket.socket() as reservation:
            reservation.bind(("127.0.0.1", 0))
            fixed_port = reservation.getsockname()[1]
        for options in ({}, {"local_port": 0}, {"local_port": fixed_port}):
            url = json.loads(
                perform("client.host.forward_port", target=str(target_port), **options)
            )["url"]
            assigned = urlsplit(url).port
            assert assigned and assigned != target_port, (options, url)
            if options.get("local_port"):
                assert assigned == fixed_port, (fixed_port, url)
            with socket.create_connection(("127.0.0.1", assigned), timeout=3) as source:
                source.sendall(b"Wayland")
                peer, _ = target.accept()
                with peer:
                    assert peer.recv(7) == b"Wayland"
                    peer.sendall(b"Rex")
                assert source.recv(3) == b"Rex"
            perform("client.host.forward_port", close=url)
            assert not rex("forward", "ls", "-s", session, "--quiet").strip()

    state = view()
    block = next(
        w for w in state["windows"] if w["window_id"] == state["active_window_id"]
    )["focused_block_id"]
    folder = home / "dir 'nested'"
    folder.mkdir()
    perform("pane.go_to_directory", path=str(folder))
    rex(
        "send",
        "-s",
        session,
        "-b",
        block,
        "pwd > " + shlex.quote(str(home / "where")) + "\n",
    )
    until(
        "directory changed",
        lambda: (home / "where").exists()
        and (home / "where").read_text().strip() == str(folder),
    )
    chosen = folder / "file with spaces and '$literal"
    chosen.write_text("Wayland literal path")
    rex("send", "-s", session, "-b", block, "cat ")
    perform("pane.insert_path", path=str(chosen))
    rex(
        "send",
        "-s",
        session,
        "-b",
        block,
        " > " + shlex.quote(str(home / "inserted")) + "\n",
    )
    until(
        "literal path inserted",
        lambda: (home / "inserted").exists()
        and (home / "inserted").read_bytes() == chosen.read_bytes(),
    )

    focus(original)

    def focus_detached():
        child = until(
            "detached xdg_toplevel",
            lambda: next((w for w in windows() if w["id"] != original["id"]), None),
        )
        focus(child)

    check_native_setup_actions(
        rex,
        client,
        session,
        home,
        key,
        clipboard,
        lambda: focus(original),
        until,
        focus_detached,
    )
    base_tab = view()["active_window_id"]
    previous = {w["id"] for w in windows()}
    perform("client.tab.new")

    def new_tab():
        state = view()
        active = state["active_window_id"]
        if active != base_tab:
            return next(w for w in state["windows"] if w["window_id"] == active)

    source = until(
        "source tab for the Wayland drag",
        new_tab,
    )
    moving = source["focused_block_id"]

    def position(window, x):
        sway(
            f"[con_id={window['id']}] floating enable, border pixel 0, "
            f"resize set 440 460, move position {x} 80"
        )

    def detach_source():
        perform("client.tab.move_to_new_window", window_id=source["window_id"])
        child = until(
            "mapped Wayland drag source",
            lambda: next((w for w in windows() if w["id"] not in previous), None),
        )
        position(child, 550)
        output_window.configure(stack_mode=X.Above)
        output_window.set_input_focus(X.RevertToParent, X.CurrentTime)
        seat.sync()
        sway(f"[con_id={child['id']}] focus")
        time.sleep(0.35)
        return child

    position(original, 20)
    detached = detach_source()
    rectangles = {window["id"]: window["rect"] for window in windows()}
    main_bounds, detached_bounds = (
        rectangles[original["id"]],
        rectangles[detached["id"]],
    )
    midpoint = main_bounds["y"] + main_bounds["height"] // 2
    main_end = main_bounds["x"] + main_bounds["width"]
    detached_start = detached_bounds["x"]
    assert main_end < detached_start, rectangles
    gap = (main_end + detached_start) // 2
    header = (detached_start + 90, detached_bounds["y"] + 65)

    def pointer_drag(
        end, *, start=header, via=(gap, midpoint), close_origin=None, cancel=False
    ):
        for event, detail, (x, y) in [
            (X.MotionNotify, 0, start),
            (X.ButtonPress, 1, start),
            (X.MotionNotify, 0, (start[0] - 20, start[1] + 17)),
            (X.MotionNotify, 0, via),
            (X.MotionNotify, 0, end),
        ]:
            if event == X.MotionNotify:
                output_window.warp_pointer(x, y)
            else:
                xtest.fake_input(seat, event, detail)
            seat.sync()
            time.sleep(0.08)
        try:
            if cancel:
                key("Escape")
            if close_origin is not None:
                close(close_origin)
        finally:
            xtest.fake_input(seat, X.ButtonRelease, 1)
            seat.sync()
            time.sleep(0.08)

    target = (main_bounds["x"] + 25, midpoint)
    # An accepted offer expires when the pointer leaves the destination.
    pointer_drag((gap, midpoint), via=target)
    assert any(
        w["window_id"] == source["window_id"] and w["focused_block_id"] == moving
        for w in view()["windows"]
    )
    pointer_drag(target, close_origin=detached)
    assert any(
        w["window_id"] == source["window_id"] and w["focused_block_id"] == moving
        for w in view()["windows"]
    )
    detach_source()
    pointer_drag(target)

    def pane_moved():
        for w in view()["windows"]:
            first = w["layers"][0]["layout"].get("split", {}).get("before", {})
            if (
                w["window_id"] != source["window_id"]
                and first.get("block_id") == moving
            ):
                return w["window_id"]

    grid_tab = until(
        "native Wayland drag splits the pane in the original window", pane_moved
    )
    until(
        "the empty detached Wayland window closes",
        lambda: len(windows()) == len(previous),
    )
    print(
        "PASS Wayland pointer drag recovers from origin close and moves the live pane",
        flush=True,
    )

    def tear_out(start):
        focus(original)
        pointer_drag((gap, midpoint), start=start)
        child = until(
            "new native window for the dragged tile",
            lambda: next((w for w in windows() if w["id"] not in previous), None),
        )
        position(child, 550)
        focus(child)
        return child

    def main_layout():
        tab = next(w for w in view()["windows"] if w["window_id"] == grid_tab)
        return tab["layers"][0]["layout"]

    def pane_header(block_id):
        # Rex rebalances the column after each split.
        x, y, _, _ = cells(main_layout())[block_id]
        return (
            main_bounds["x"] + 55 + round(x * (main_bounds["width"] - 8)),
            main_bounds["y"] + 65 + round(y * (main_bounds["height"] - 46)),
        )

    # Return the same live pane above each tile of a 2x2 grid. On the first
    # drop a floating header covers the card beneath the blue highlight.
    torn = tear_out(pane_header(moving))
    first = main_layout()["block_id"]
    rex("split", "-s", session, "-b", first, "--split=right", "--", "/bin/sh")
    second = main_layout()["split"]["after"]["block_id"]
    for block in (first, second):
        rex("split", "-s", session, "-b", block, "--split=below", "--", "/bin/sh")

    headers = "client.setting.interface.panes.headers"
    perform(headers, value="onHover")
    # Enter the source body before pressing its newly floating header.
    output_window.warp_pointer(header[0], header[1] + 70)
    seat.sync()
    time.sleep(0.2)
    perform("client.pane_header.reveal")
    for column in ("after", "before"):
        for row in ("after", "before"):
            anchor = main_layout()["split"][column]["split"][row]["block_id"]
            pointer_drag(pane_header(anchor))
            until(
                f"pane returned above {anchor}",
                lambda: len(windows()) == len(previous),
            )
            pair = main_layout()["split"][column]["split"][row]["split"]
            assert pair["direction"] == "vertical"
            assert pair["before"]["block_id"] == moving
            assert pair["after"]["block_id"] == anchor
            if column == row == "after":
                perform(headers, value="always")
            torn = tear_out(pane_header(moving))
    print(
        "PASS Wayland pane return to every tile, including a floating header",
        flush=True,
    )

    # Split the pane in the detached window.
    rex("split", "-s", session, "-b", moving, "--split=right", "--", "/bin/sh")
    # Tear-out must use the source window's session even after the original
    # window has navigated away.
    elsewhere = json.loads(rex("new", "Elsewhere", "--json"))["session_id"]
    perform("session.select", session_id=elsewhere)
    until("parent switched sessions", lambda: shows_session(elsewhere))
    focus(torn)
    start = (detached_start + 55, detached_bounds["y"] + 65)
    shift = seat.keysym_to_keycode(XK.string_to_keysym("Shift_L"))
    xtest.fake_input(seat, X.KeyPress, shift)
    seat.sync()
    try:
        pointer_drag((gap, midpoint), start=start, cancel=True)
        assert pane_moved() and len(windows()) == len(previous) + 1
        pointer_drag((gap, midpoint), start=start)
    finally:
        xtest.fake_input(seat, X.KeyRelease, shift)
        seat.sync()
    until(
        "second tear-out from a detached split",
        lambda: len(windows()) == len(previous) + 2,
    )
    assert any(
        w["layers"][0]["layout"].get("block_id") == moving for w in view()["windows"]
    )
    print(
        "PASS Wayland pane tear-out, Escape and Shift-drag with multiple windows",
        flush=True,
    )
    print(
        "PASS native Wayland diagnostics, host, forwarding, file and setup actions",
        flush=True,
    )
