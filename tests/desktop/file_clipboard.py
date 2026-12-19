"""Copy two images in Nautilus and paste them into an isolated SSH terminal."""

import hashlib
import json
import re
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import time
from urllib.parse import unquote, urlsplit

from PIL import Image
from Xlib import X, XK
from Xlib.ext import xtest

from ssh_forward import ssh_workspace, start_ssh_desktop


def check_file_clipboard(
    binary,
    directory,
    cleanup,
    env,
    until,
    stop,
    skip,
    *,
    wayland_windows=None,
    seat=None,
    opencode_image=False,
):
    programs = (
        ("nautilus", "wl-paste", "wl-copy")
        if wayland_windows
        else ("nautilus", "xclip")
    )
    for program in programs:
        if not shutil.which(program):
            skip(f"install {program} to test file-manager clipboard offers")

    originals = directory / "desktop files"
    originals.mkdir()
    images = [originals / "01 naïve #100%.png", originals / "02 it's a photo.png"]
    if opencode_image:
        opencode = shutil.which("opencode")
        if not opencode:
            skip("install OpenCode for its remote image-attachment check")
    else:
        # A single worker keeps paste order deterministic across both file offers.
        preferences = directory / "rexorz" / "preferences.json"
        preferences.parent.mkdir(exist_ok=True)
        preferences.write_text(
            json.dumps({"options": {"client.setting.terminal.uploads.concurrency": 1}})
        )
    for path, color in zip(images, ("#f263a3", "#51bed3"), strict=True):
        Image.new("RGB", (3, 5), color).save(path)
    if wayland_windows:
        assert "DISPLAY" not in env and env["WAYLAND_DISPLAY"]
        env.update(GDK_BACKEND="wayland", GSK_RENDERER="cairo", GTK_A11Y="none")
        rex, session, desktop, start = start_ssh_desktop(
            binary, directory, cleanup, env, until, stop, skip, client_files=originals
        )
        terminal = until(
            "SSH workspace on Wayland",
            lambda: next(
                (
                    w
                    for w in wayland_windows()
                    if w["pid"] == desktop.pid and w["shell"] == "xdg_shell"
                ),
                None,
            ),
        )
        x = seat
        compositor = until(
            "nested compositor seat",
            lambda: next(
                (
                    w
                    for w in x.screen().root.query_tree().children
                    if w.get_attributes().map_state == X.IsViewable
                    and w.get_geometry().width >= 700
                ),
                None,
            ),
        )
        compositor.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()
    else:
        rex, session, terminal, x, _, start = ssh_workspace(
            binary, directory, cleanup, env, until, stop, skip, client_files=originals
        )
    start("nautilus", "nautilus", "--select", images[0])

    def find_nautilus():
        if wayland_windows:
            return next(
                (
                    w
                    for w in wayland_windows()
                    if w["app_id"] == "org.gnome.Nautilus"
                    and w["shell"] == "xdg_shell"
                    and originals.name in w["name"]
                ),
                None,
            )
        for window in x.screen().root.query_tree().children:
            if (
                any("nautilus" in name.lower() for name in window.get_wm_class() or ())
                and window.get_attributes().map_state == X.IsViewable
            ):
                return window

    def focus(window):
        if wayland_windows:
            subprocess.run(
                ["swaymsg", "-q", f"[con_id={window['id']}] focus"], env=env, check=True
            )
            focused = until(
                "Sway keyboard focus on the target window",
                lambda: next(
                    (
                        w
                        for w in wayland_windows()
                        if w["id"] == window["id"] and w["focused"]
                    ),
                    None,
                ),
            )
            compositor.configure(stack_mode=X.Above)
            compositor.set_input_focus(X.RevertToParent, X.CurrentTime)
            x.sync()
            if focused["app_id"] == "org.gnome.Nautilus":
                # Give the file grid keyboard focus using the current layout.
                # The two copied files are in the top row of this private folder.
                rect = focused["rect"]
                px = rect["x"] + rect["width"] * 3 // 4
                py = rect["y"] + rect["height"] // 2
                xtest.fake_input(x, X.MotionNotify, x=px, y=py)
                x.sync()
                time.sleep(0.02)
                for event in (X.ButtonPress, X.ButtonRelease):
                    xtest.fake_input(x, event, 1)
                    x.sync()
            key("Control_L")
            return
        window.configure(stack_mode=X.Above)
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()

    def key(*names):
        codes = [x.keysym_to_keycode(XK.string_to_keysym(name)) for name in names]
        for code in codes:
            xtest.fake_input(x, X.KeyPress, code)
        for code in reversed(codes):
            xtest.fake_input(x, X.KeyRelease, code)
        x.sync()

    def clipboard(target):
        if wayland_windows:
            command = (
                ["wl-paste", "--list-types"]
                if target == "TARGETS"
                else [
                    "wl-paste",
                    "--no-newline",
                    "--type",
                    "text/plain" if target == "UTF8_STRING" else target,
                ]
            )
        else:
            command = ["xclip", "-selection", "clipboard", "-o", "-target", target]
        result = subprocess.run(command, env=env, capture_output=True, timeout=2)
        return result.stdout if result.returncode == 0 else b""

    file_window = until("Nautilus file window", find_nautilus)

    def copy_selection(expected):
        # The SSH workspace can finish attaching after Nautilus first maps.
        # Restore the file manager before each real copy attempt.
        focus(file_window)
        if len(expected) == 1:
            key("Home")
        else:
            key("Control_L", "a")
        key("Control_L", "c")
        if wayland_windows:
            time.sleep(0.1)
        uris = clipboard("text/uri-list").decode().splitlines()
        paths = [Path(unquote(urlsplit(uri).path)) for uri in uris]
        return paths if set(paths) == set(expected) else None

    first_selection = images[:1] if opencode_image else images
    order = until(
        "Nautilus copied the selected files", lambda: copy_selection(first_selection)
    )
    print(
        "Nautilus clipboard formats:",
        clipboard("TARGETS").decode().splitlines(),
        flush=True,
    )
    focus(terminal)
    state = json.loads(rex("api", "call", "-s", session, "session.view"))
    block = state["windows"][0]["focused_block_id"]

    def send(text):
        rex("send", "-s", session, "-b", block, text)

    def screen():
        return rex("capture", "-s", session, "-b", block, "--trim", "--unwrap")

    if opencode_image:
        # The private Rex server has only loopback and an empty mount over the
        # original directory. Run OpenCode without a display or user credentials.
        command = [
            "env",
            "-i",
            f"HOME={directory}",
            f"PATH={env['PATH']}",
            "TERM=xterm-256color",
            f"XDG_DATA_HOME={directory}/opencode-data",
            f"XDG_CONFIG_HOME={directory}/opencode-config",
            f"XDG_STATE_HOME={directory}/opencode-state",
            f"XDG_CACHE_HOME={directory}/opencode-cache",
            "OPENCODE_DISABLE_AUTOUPDATE=1",
            opencode,
            "--standalone",
            str(directory),
        ]
        send("exec " + shlex.join(command) + "\n")
        try:
            until("OpenCode prompt", lambda: "Ask anything" in screen(), seconds=30)
        except AssertionError as error:
            raise AssertionError("OpenCode startup screen:\n" + screen()) from error
        key("Control_L", "v")
        try:
            until(
                "OpenCode image attachment in unsent draft",
                lambda: "[Image 1]" in screen(),
            )
        except AssertionError as error:
            raise AssertionError(
                "OpenCode draft after file paste:\n" + screen()
            ) from error
        until("Nautilus copied the pair", lambda: copy_selection(images))
        focus(terminal)
        key("Control_L", "v")
        try:
            until(
                "OpenCode attached the two-image batch to the same draft",
                lambda: len(re.findall(r"\[Image \d+\]", screen())) == 3,
            )
        except AssertionError as error:
            raise AssertionError(
                "OpenCode draft after second paste:\n" + screen()
            ) from error
        for source, copies in zip(images, (2, 1), strict=True):
            uploaded = list((directory / "state/uploads").rglob(source.name))
            assert len(uploaded) == copies, uploaded
            assert all(path.read_bytes() == source.read_bytes() for path in uploaded)
        print(
            "PASS OpenCode attached a Nautilus image and a two-image batch over SSH. All three uploads matched the originals.",
            flush=True,
        )
        return

    collector = Path(__file__).with_name("external_drop.py").resolve()

    def paste_files(label, expected):
        receipt = directory / (label + ".json")
        destination = directory / f"{label}-uploads"
        destination.mkdir()
        send("cd " + shlex.quote(str(destination)) + "\n")
        send(
            shlex.join(
                [
                    sys.executable,
                    str(collector),
                    "--receive",
                    str(receipt),
                    str(originals),
                ]
            )
            + " "
        )
        key("Control_L", "v")

        def both_paths():
            text = screen().partition(str(receipt))[2]
            return "100%.png" in text and "photo.png" in text

        until("both remote upload paths inserted", both_paths)
        send("\n")
        until(
            "shell opened both copied files",
            lambda: receipt.exists() and receipt.stat().st_size,
        )
        arrived = json.loads(receipt.read_text())
        assert len(arrived) == len(expected), arrived
        for original, (path, digest) in zip(expected, arrived, strict=True):
            assert Path(path) == destination / original.name, path
            assert digest == hashlib.sha256(original.read_bytes()).hexdigest()

    paste_files("nautilus", order)
    if wayland_windows:
        reversed_order = list(reversed(order))
        offer = "\r\n".join(
            ["# copied files", *(f.as_uri() for f in reversed_order), ""]
        ).encode()
        subprocess.run(
            ["wl-copy", "--type", "text/uri-list"],
            env=env,
            input=offer,
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        until("explicit Wayland URI offer", lambda: clipboard("text/uri-list") == offer)
        paste_files("uri-offer", reversed_order)
        print(
            "PASS Wayland text/uri-list preserved both remote file digests in reversed order.",
            flush=True,
        )

    # A path copied as plain text may name an existing desktop file.
    literal = str(images[0])
    command = (
        ["wl-copy", "--type", "text/plain"]
        if wayland_windows
        else ["xclip", "-selection", "clipboard", "-i", "-target", "UTF8_STRING"]
    )
    subprocess.run(
        command,
        env=env,
        input=literal.encode(),
        check=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    until(
        "literal path on text clipboard",
        lambda: clipboard("UTF8_STRING").decode() == literal,
    )
    received = directory / "literal-path"
    send('IFS= read -r path; printf %s "$path" > ' + shlex.quote(str(received)) + "\n")
    key("Control_L", "v")
    key("Return")
    until(
        "remote shell received literal path",
        lambda: received.exists() and received.read_text() == literal,
    )
    print(
        "PASS Nautilus files arrived over SSH with intact filenames, contents and order. Plain text path pasted literally.",
        flush=True,
    )
