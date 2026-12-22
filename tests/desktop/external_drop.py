"""Pass a real GTK file drag into a nonfocused terminal on an SSH-connected Rex server."""

import hashlib
import json
from pathlib import Path
import shlex
import sys
import time


def drag_source(paths):
    import gi

    gi.require_version("Gtk", "3.0")
    gi.require_version("Gdk", "3.0")
    from gi.repository import Gdk, Gtk

    window = Gtk.Window(title="Rex test file selection")
    window.set_decorated(False)
    window.set_default_size(210, 90)
    window.move(760, 100)
    row = Gtk.EventBox()
    row.add(Gtk.Label(label="Drag selected files"))
    row.drag_source_set(
        Gdk.ModifierType.BUTTON1_MASK,
        [
            Gtk.TargetEntry.new("text/plain", 0, 0),
            Gtk.TargetEntry.new("text/uri-list", 0, 1),
        ],
        Gdk.DragAction.COPY,
    )

    def supply(widget, context, selection, info, timestamp):
        if info == 1:
            selection.set_uris([path.as_uri() for path in paths])
        else:
            selection.set_text("\n".join(str(path) for path in paths), -1)

    row.connect("drag-data-get", supply)
    window.add(row)
    window.show_all()
    Gtk.main()


def check_ssh_drop(binary, directory, cleanup, env, until, stop, skip):
    try:
        import gi

        gi.require_version("Gtk", "3.0")
    except (ImportError, ValueError):
        skip("install GTK 3 and its Python GObject bindings")
    from Xlib import X, Xatom
    from Xlib.ext import xtest
    from ssh_forward import ssh_workspace

    client_files = directory / "desktop-files"
    client_files.mkdir()
    sources = [client_files / "naïve 100%.bin", client_files / "second's receipt.txt"]
    sources[0].write_bytes(bytes(range(256)) * 32768)
    sources[1].write_text("Only the desktop can see this original.\n")
    sources.reverse()
    prefs = directory / "rexorz"
    prefs.mkdir(exist_ok=True)
    (prefs / "preferences.json").write_text(
        json.dumps({"options": {"client.setting.terminal.uploads.concurrency": 1}})
    )
    rex, session, window, x, _, start = ssh_workspace(
        binary, directory, cleanup, env, until, stop, skip, client_files=client_files
    )
    aware = window.get_full_property(x.intern_atom("XdndAware"), Xatom.ATOM)
    assert aware and aware.format == 32 and list(aware.value) == [5], aware
    state = json.loads(rex("api", "call", "-s", session, "session.view"))
    target = state["windows"][0]["focused_block_id"]
    rex("split", "-s", session, "--split=right", "--", "/bin/sh")
    state = json.loads(rex("api", "call", "-s", session, "session.view"))
    neighbor = state["windows"][0]["focused_block_id"]
    assert neighbor != target
    receipt = directory / "drop-receipt.json"
    module = Path(__file__).resolve()
    collector = shlex.join(
        [sys.executable, str(module), "--receive", str(receipt), str(client_files)]
    )
    rex("send", "-s", session, "-b", target, collector + " ")

    source = start("drag-source", sys.executable, "-B", module, "--source", *sources)
    root = x.screen().root
    pid_atom = x.intern_atom("_NET_WM_PID")

    def source_window():
        if source.poll() is not None:
            raise AssertionError((directory / "drag-source.log").read_text())
        for candidate in root.query_tree().children:
            pid = candidate.get_full_property(pid_atom, X.AnyPropertyType)
            if (
                pid
                and pid.value[0] == source.pid
                and candidate.get_wm_name() == "Rex test file selection"
                and candidate.get_attributes().map_state == X.IsViewable
            ):
                return candidate

    source_window = until("file selection window", source_window)
    origin = root.translate_coords(source_window, 50, 40)
    destination = root.translate_coords(window, 220, 240)
    xtest.fake_input(x, X.MotionNotify, x=origin.x, y=origin.y)
    xtest.fake_input(x, X.ButtonPress, 1)
    x.sync()
    for step in range(1, 25):
        xtest.fake_input(
            x,
            X.MotionNotify,
            x=round(origin.x + (destination.x - origin.x) * step / 24),
            y=round(origin.y + (destination.y - origin.y) * step / 24),
        )
        x.sync()
        time.sleep(0.025)
    xtest.fake_input(x, X.ButtonRelease, 1)
    x.sync()

    def terminal_text(block):
        return rex("capture", "-s", session, "-b", block, "--trim", "--unwrap")

    def both_paths():
        text = terminal_text(target)
        first, second = "receipt.txt" in text, "100%.bin" in text
        assert first == second, f"partial drop inserted into the shell: {text}"
        return first and second

    until("both uploaded paths pasted in the drop target", both_paths)
    other = terminal_text(neighbor)
    assert "100%.bin" not in other and "receipt.txt" not in other
    rex("send", "-s", session, "-b", target, "\n")
    until("shell processed the dropped paths", receipt.exists)
    arrived = json.loads(receipt.read_text())
    expected = [
        [str(directory / path.name), hashlib.sha256(path.read_bytes()).hexdigest()]
        for path in sources
    ]
    assert arrived == expected, arrived
    print(
        f"GTK file selection reached SSH pane {target}; verified both filenames and file digests",
        flush=True,
    )


if __name__ == "__main__":
    if sys.argv[1] == "--source":
        drag_source([Path(p) for p in sys.argv[2:]])
    elif sys.argv[1] == "--receive":
        receipt, client_files, *uploads = map(Path, sys.argv[2:])
        assert not list(
            client_files.iterdir()
        ), "remote shell can see the desktop originals"
        result = [
            (
                str(path.resolve(strict=True)),
                hashlib.sha256(path.read_bytes()).hexdigest(),
            )
            for path in uploads
        ]
        receipt.write_text(json.dumps(result))


def check_wayland_export(
    binary, directory, cleanup, env, seat, windows, until, stop, skip
):
    import os
    import shutil
    import subprocess
    from Xlib import X
    from Xlib.ext import xtest
    from ssh_forward import start_ssh_desktop

    if not shutil.which("nautilus"):
        skip("install Nautilus to receive the exported folder")
    destination = directory / "desktop"
    staging = directory / "staging"
    destination.mkdir()
    staging.mkdir()
    env.update(
        TMPDIR=str(staging),
        GDK_BACKEND="wayland",
        GSK_RENDERER="cairo",
        GTK_A11Y="none",
    )
    assert "DISPLAY" not in env
    rex, session, desktop, start = start_ssh_desktop(
        binary, directory, cleanup, env, until, stop, skip, client_files=destination
    )
    source = directory / "remote"
    name = Path("folder/sub/test.bin")
    (source / name).parent.mkdir(parents=True)
    data = os.urandom(14 * 1024 * 1024)
    (source / name).write_bytes(data)
    terminal = json.loads(rex("api", "call", "-s", session, "session.view"))["windows"][
        0
    ]["focused_block_id"]
    rex(
        "block",
        "new",
        "-s",
        session,
        "-b",
        terminal,
        "com.superlogical.fs.browser",
        json.dumps({"working_dir": str(source)}),
    )
    start("nautilus", "nautilus", destination)
    until(
        "native file manager",
        lambda: any(w["app_id"] == "org.gnome.Nautilus" for w in windows()),
    )
    subprocess.run(
        [
            "swaymsg",
            "-q",
            f"[pid={desktop.pid}] border none, resize set width 680 px, focus",
        ],
        env=env,
        check=True,
    )
    until(
        "fixed browser geometry",
        lambda: any(
            w["pid"] == desktop.pid and w["rect"]["width"] == 680 for w in windows()
        ),
    )
    output = next(
        w
        for w in seat.screen().root.query_tree().children
        if w.get_attributes().map_state == X.IsViewable
        and w.get_geometry().width >= 1024
    )
    output.set_input_focus(X.RevertToParent, X.CurrentTime)
    time.sleep(1)
    seat.sync()

    def pointer(event, detail=0, **position):
        xtest.fake_input(seat, event, detail, **position)
        seat.sync()
        time.sleep(0.025)

    def click(x, y):
        pointer(X.MotionNotify, x=x, y=y)
        pointer(X.ButtonPress, 1)
        # A repaint during a real click used to discard the pending mouse down.
        time.sleep(0.08)
        pointer(X.ButtonRelease, 1)
        time.sleep(0.25)

    def drag():
        pointer(X.MotionNotify, x=416, y=105)
        pointer(X.ButtonPress, 1)
        for i in range(1, 31):
            pointer(X.MotionNotify, x=416 + i * 17, y=105 + i * 7)
        pointer(X.ButtonRelease, 1)
        until("outgoing staging directory", lambda: next(staging.glob("*/*"), None))
        time.sleep(0.45)

    drag()
    click(610, 105)
    click(620, 145)
    until(
        "cancelled drag removed partial files",
        lambda: not list(staging.glob("*/*")),
        seconds=4,
    )
    assert not list(destination.iterdir())
    drag()
    target = destination / name
    until(
        "export retry",
        lambda: target.exists() and target.stat().st_size == len(data),
        seconds=45,
    )
    assert target.read_bytes() == data
    print("PASS Wayland cancelled a slow folder export and retried it intact")
