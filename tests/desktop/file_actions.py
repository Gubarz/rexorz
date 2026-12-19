"""Exercise terminal file actions over the private desktop display, portal and Rex server."""

import base64
import json
import os
import shlex
import shutil
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from PIL import Image, ImageGrab
from Xlib import X, XK
from Xlib.ext import xtest


def portal(root):
    import dbus
    import dbus.service
    from dbus.mainloop.glib import DBusGMainLoop
    from gi.repository import GLib

    DBusGMainLoop(set_as_default=True)
    bus = dbus.SessionBus()
    service = dbus.service.BusName(
        "org.freedesktop.portal.Desktop", bus, do_not_queue=True
    )
    path = "/org/freedesktop/portal/desktop"

    class Request(dbus.service.Object):
        @dbus.service.signal("org.freedesktop.portal.Request", signature="ua{sv}")
        def Response(self, code, results):
            pass

    class ApplicationPortal(dbus.service.Object):
        @dbus.service.method(
            "org.freedesktop.DBus.Properties", in_signature="s", out_signature="a{sv}"
        )
        def GetAll(self, interface):
            if interface in (
                "org.freedesktop.portal.FileChooser",
                "org.freedesktop.portal.OpenURI",
            ):
                return {"version": dbus.UInt32(3)}
            return {}

        def reply(self, sender, options, code, values):
            ident = sender[1:].replace(".", "_")
            link = f"{path}/request/{ident}/{options['handle_token']}"
            request = Request(service, link)

            def respond():
                request.Response(dbus.UInt32(code), values)
                request.remove_from_connection()
                return False

            GLib.timeout_add(45, respond)
            return dbus.ObjectPath(link)

        @dbus.service.method(
            "org.freedesktop.portal.OpenURI",
            in_signature="sha{sv}",
            out_signature="o",
            sender_keyword="sender",
        )
        def OpenFile(self, parent, file, options, sender=None):
            assert options.get("writable"), options
            fd = file.take()
            try:
                target = os.readlink(f"/proc/self/fd/{fd}")
            finally:
                os.close(fd)
            with (root / "activated-files").open("a") as recorded:
                print(target, file=recorded)
            return self.reply(sender, options, 0, {})

    class Portal(ApplicationPortal):
        @dbus.service.method(
            "org.freedesktop.portal.FileChooser",
            in_signature="ssa{sv}",
            out_signature="o",
            sender_keyword="sender",
        )
        def OpenFile(self, parent, title, options, sender=None):
            data = json.loads((root / "choose.json").read_text())
            (root / "chooser.log").write_text(
                json.dumps([str(title), str(options.get("filters", []))])
            )
            return self.reply(
                sender,
                options,
                1 if data is None else 0,
                {}
                if data is None
                else {
                    "uris": dbus.Array([Path(p).as_uri() for p in data], signature="s")
                },
            )

        @dbus.service.method(
            "org.freedesktop.portal.FileChooser",
            in_signature="ssa{sv}",
            out_signature="o",
            sender_keyword="sender",
        )
        def SaveFile(self, parent, title, options, sender=None):
            destination = json.loads((root / "save.json").read_text())
            if destination is None:
                return self.reply(sender, options, 1, {})
            return self.reply(
                sender,
                options,
                0,
                {"uris": dbus.Array([Path(destination).as_uri()], signature="s")},
            )

        @dbus.service.method(
            "org.freedesktop.portal.OpenURI",
            in_signature="ssa{sv}",
            out_signature="o",
            sender_keyword="sender",
        )
        def OpenURI(self, parent, uri, options, sender=None):
            with (root / "activated").open("a") as recorded:
                print(uri, file=recorded)
            return self.reply(sender, options, 0, {})

    Portal(service, path)
    (root / "portal-ready").touch()
    GLib.MainLoop().run()


def check_rex_open(root, rex, client, session, block, until):
    url = "https://example.invalid/rex-open?value=1#result"
    rex("-C", client, "open", url)
    activated = root / "activated"
    until("requested URL reached the desktop portal", activated.exists)
    assert activated.read_text().splitlines() == [url]

    document = root / "report #1:42.txt"
    document.write_text("fixture\n")
    marker = root / "open-exit"
    command = shlex.join(["rex", "open", str(document)])
    rex("send", "-s", session, "-b", block, f"{command}; echo $? > {marker}\n")
    until("rex open returned in the originating terminal", marker.exists)
    assert marker.read_text().strip() == "0"
    files = root / "activated-files"
    until("requested file reached the desktop portal", files.exists)
    assert files.read_text().splitlines() == [str(document)]

    browser = root / "browser-command"
    browser_exit = root / "browser-exit"
    browser_url = "https://example.invalid/rex-browser-sign-in"
    command = (
        f'printf "%s" "$BROWSER" > {shlex.quote(str(browser))}; '
        f'"$BROWSER" {shlex.quote(browser_url)}; '
        f"echo $? > {shlex.quote(str(browser_exit))}"
    )
    rex("send", "-s", session, "-b", block, command + "\n")
    until("BROWSER returned through rex-open", browser_exit.exists)
    assert browser.read_text() == "rex-open"
    assert browser_exit.read_text().strip() == "0"
    assert activated.read_text().splitlines() == [url, browser_url]
    print("PASS rex open and BROWSER=rex-open reach the local desktop portal")


def check_files(
    root,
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
):
    from prior_settings import settings_click, settings_words

    block = view()["focused_block_id"]
    target = ("-s", session, "-b", block)

    def send(s):
        rex("send", *target, s)

    def finish(command, marker):
        send(command + "\n")
        until("terminal result", marker.exists)

    link_serial = 0

    def marked_point(color):
        def pixels():
            im = ImageGrab.grab(
                (0, 0, 930, 610), xdisplay=x.get_display_name()
            ).convert("RGB")
            if not any(
                c == color and n > 100 for n, c in im.getcolors(im.width * im.height)
            ):
                return None
            return next(
                (
                    (i, j)
                    for j in range(im.height)
                    for i in range(im.width)
                    if im.getpixel((i, j)) == color
                ),
                None,
            )

        return until("marked terminal text rendered", pixels)

    def show_links(*entries, suffix=""):
        nonlocal link_serial
        script = root / "links"
        colors = []
        lines = []
        for text, uri in entries:
            link_serial += 1
            color = (78, 54, 145 + link_serial)
            colors.append(color)
            rgb = ";".join(map(str, color))
            if uri:
                text = f"\x1b]8;;{uri}\x07{text}\x1b]8;;\x07"
            lines.append(f"\x1b[48;2;{rgb}m{text}\x1b[0m")
        script.write_text("\x1b[2J\x1b[H" + "\r\n".join(lines) + "\r\n")
        send("cat " + shlex.quote(str(script)) + suffix + "\n")
        return [marked_point(color) for color in colors]

    def show_uri(uri):
        return show_links(("  LINK  ", uri))[0]

    def ctrl_click(point):
        ctrl = x.keysym_to_keycode(XK.string_to_keysym("Control_L"))
        xtest.fake_input(x, X.MotionNotify, x=point[0] + 2, y=point[1] + 2)
        for kind, code in [
            (X.KeyPress, ctrl),
            (X.ButtonPress, 1),
            (X.ButtonRelease, 1),
            (X.KeyRelease, ctrl),
        ]:
            xtest.fake_input(x, kind, code)
            x.sync()

    where = root / "space and ' apostrophe"
    where.mkdir()
    perform("pane.go_to_directory", path=str(where))
    cwd = root / "cwd"
    finish("pwd > " + shlex.quote(str(cwd)), cwd)
    assert cwd.read_text().strip() == str(where)

    chosen = where / "kept file.txt"
    chosen.write_text("a selected file\n")
    saved = root / "downloaded.txt"
    (root / "save.json").write_text(json.dumps(str(saved)))
    perform("pane.download", path=str(chosen))
    assert saved.read_bytes() == chosen.read_bytes()
    saved.write_text("Keep the existing file\n")
    try:
        perform("pane.download", path=str(chosen))
    except subprocess.CalledProcessError as error:
        assert "already exists" in error.output.lower()
    else:
        raise AssertionError("download silently overwrote its destination")
    assert saved.read_text() == "Keep the existing file\n"
    (root / "save.json").write_text("null")
    try:
        perform("pane.download", path=str(chosen))
    except subprocess.CalledProcessError as error:
        assert "cancel" in error.output.lower()
    else:
        raise AssertionError("save dialog cancellation reported success")
    print(
        "PASS native download saved a file and preserved an occupied destination",
        flush=True,
    )

    def inserted(tag, operation):
        out = root / tag
        send("printf %s ")
        operation()
        finish(" > " + shlex.quote(str(out)), out)
        return out.read_text()

    assert inserted(
        "typed", lambda: perform("pane.insert_path", path=str(chosen))
    ) == str(chosen)

    def first_row():
        with ThreadPoolExecutor(1) as pool:
            result = pool.submit(perform, "pane.insert_path")
            time.sleep(0.35)
            key("Return")
            result.result(timeout=4)

    assert inserted("recent", first_row) == str(chosen)
    perform("client.setting.terminal.path_browser.recent_paths", value=False)
    assert inserted("no-recent", first_row) == str(where)
    perform("client.setting.terminal.path_browser.recent_paths", value=True)

    # A file-chooser grant may have no extension even when its MIME is image/png.
    png = root / "matching-image-mime"
    png.write_bytes(
        base64.b64decode(
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAFgQIA60w09gAAAABJRU5ErkJggg=="
        )
    )
    for action, local in [("pane.insert_file", chosen), ("pane.insert_photo", png)]:
        (root / "choose.json").write_text(json.dumps([str(local)]))
        output = root / (action + ".received")
        send("cat ")
        perform(action)
        finish(" > " + shlex.quote(str(output)), output)
        until(
            "transferred selection contents",
            lambda local=local, output=output: output.read_bytes()
            == local.read_bytes(),
        )
        title, filters = json.loads((root / "chooser.log").read_text())
        assert (
            ("Photo" in title and "image/*" in filters)
            if action.endswith("photo")
            else "File" in title
        )
    (root / "choose.json").write_text("null")
    try:
        perform("pane.insert_file")
    except subprocess.CalledProcessError as error:
        assert "cancel" in error.output.lower()
    else:
        raise AssertionError("file picker cancellation reported success")

    fetched = threading.Event()

    class Site(BaseHTTPRequestHandler):
        def do_GET(self):
            payload = b"<html><title>Rex Quick Look Fixture</title><p>Fetched the actual page.</p></html>"
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(payload)
            fetched.set()

        def log_message(self, *args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Site) as http:
        threading.Thread(target=http.serve_forever, daemon=True).start()
        try:
            show_uri(f"http://127.0.0.1:{http.server_address[1]}/proof")
            key("Control_L", "Shift_L", "y")
            quick = until("Quick Look window", lambda: titled_window("Quick Look"))
            assert fetched.wait(4), "preview did not resolve visible OSC 8 target"
            dismiss_window(quick)
            until("preview closed", lambda: not titled_window("Quick Look"))
        finally:
            http.shutdown()
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    media = []
    color = (210, 37, 135)
    if shutil.which("pdftoppm"):
        pdf = root / "color sample.pdf"
        Image.new("RGB", (160, 100), color).save(pdf, format="PDF")
        media.append(pdf)
    if shutil.which("ffmpeg"):
        movie = root / "color clip.mov"
        subprocess.run(
            [
                "ffmpeg",
                "-nostdin",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=color=0xd22587:size=160x100:duration=0.25",
                "-threads",
                "1",
                "-c:v",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                str(movie),
            ],
            check=True,
        )
        # The decoder must seek back from the trailing MOV index.
        assert movie.stat().st_size > 65536
        media.append(movie)
    for path in media:
        show_uri(path.as_uri())
        perform("client.quick_look")
        quick = until(
            "Quick Look opened for " + path.suffix, lambda: titled_window("Quick Look")
        )

        def rendered():
            image = ImageGrab.grab(
                (0, 0, 930, 610), xdisplay=x.get_display_name()
            ).convert("RGB")
            return any(
                count > 2000
                and all(abs(x - y) <= 8 for x, y in zip(pixel, color, strict=True))
                for count, pixel in image.getcolors(image.width * image.height)
            )

        until("preview rendered the colored page or frame from " + path.name, rendered)
        dismiss_window(quick)
        until("preview closed", lambda: not titled_window("Quick Look"))
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()
    if shutil.which("tesseract"):
        # Neither fixture's contents are printed in the terminal. The text can
        # appear in this screenshot only when Quick Look resolves the right file.
        for name, operand, color in [
            ("quoted notes.txt", "'quoted notes.txt'", (60, 111, 74)),
            ("README.md", "README.md", (115, 65, 96)),
        ]:
            (where / name).write_text("Native preview document")
            shown = root / "bare-screen"
            shown.write_bytes(
                b"\x1b[2J\x1b[H\x1b[48;2;"
                + b";".join(str(n).encode() for n in color)
                + b"m"
                + operand.encode()
                + b"\x1b[0m\n"
            )
            send("cat " + shlex.quote(str(shown)) + "\n")

            def visible_operand(color=color):
                screen = ImageGrab.grab(
                    (0, 0, 930, 610), xdisplay=x.get_display_name()
                ).convert("RGB")
                return any(
                    c == color and count > 100
                    for count, c in screen.getcolors(screen.width * screen.height)
                )

            until("visible plain terminal filename", visible_operand)
            perform("client.quick_look")
            preview = until("file preview window", lambda: titled_window("Quick Look"))
            preview.configure(x=0, y=0, width=720, height=500, stack_mode=X.Above)
            x.sync()

            def preview_loaded():
                png = root / "quick-look-document.png"
                screen = ImageGrab.grab((0, 0, 720, 500), xdisplay=x.get_display_name())
                screen.resize((1440, 1000)).save(png)
                out = subprocess.run(
                    ["tesseract", png, "stdout", "--psm", "11"],
                    capture_output=True,
                    text=True,
                    timeout=4,
                )
                return "Native preview document" in out.stdout

            until("Quick Look resolved " + operand, preview_loaded)
            dismiss_window(preview)
            until("file preview closed", lambda: not titled_window("Quick Look"))
            window.set_input_focus(X.RevertToParent, X.CurrentTime)
            x.sync()
    link = "rex-proof://example/target"
    pt = show_uri(link)
    perform("client.setting.terminal.links.custom_schemes", value="never")
    ctrl_click(pt)
    time.sleep(0.2)
    assert not (root / "activated").exists()
    perform("client.setting.terminal.links.custom_schemes", value="always")
    ctrl_click(pt)
    until(
        "custom scheme delivered to desktop",
        lambda: (root / "activated").exists()
        and link in (root / "activated").read_text(),
    )
    perform("client.setting.terminal.links.custom_schemes", value="ask")
    activated_files = root / "activated-files"
    other = where / "wrong-file.txt"
    other.write_text("Wrong preview source\n")
    chosen.write_text("Native pointer selected source\n" * 4)
    _, selected = show_links((other.name, None), (f"{chosen.name}:3", None))
    xtest.fake_input(x, X.MotionNotify, x=selected[0] + 14, y=selected[1] + 2)
    x.sync()
    if shutil.which("tesseract"):
        perform("client.quick_look")
        quick = until(
            "pointer-seeded Quick Look opened", lambda: titled_window("Quick Look")
        )
        quick.configure(x=0, y=0, width=720, height=500, stack_mode=X.Above)
        until(
            "Quick Look opened on the second, unquoted path",
            lambda: {"native", "pointer", "selected", "source"}
            <= {word for word, _, _ in settings_words(quick, x)},
        )
        dismiss_window(quick)
        until(
            "pointer-seeded Quick Look closed", lambda: not titled_window("Quick Look")
        )
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()
    shift = x.keysym_to_keycode(XK.string_to_keysym("Shift_L"))
    xtest.fake_input(x, X.KeyPress, shift)
    settings_click(x, selected[0] + 2, selected[1] + 2)
    xtest.fake_input(x, X.KeyRelease, shift)
    x.sync()
    quick = until("Shift-click preview", lambda: titled_window("Quick Look"))
    quick.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    key("Return")
    until("Enter opened the clicked file", activated_files.exists)
    assert activated_files.read_text().splitlines() == [str(chosen)]
    activated_files.unlink()
    dismiss_window(quick)
    until("Shift-click preview closed", lambda: not titled_window("Quick Look"))
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    ctrl_click(selected)
    until(
        "native application received the exact file and no line suffix",
        activated_files.exists,
    )
    assert activated_files.read_text().splitlines() == [str(chosen)]

    subdir = where / "inner"
    subdir.mkdir()
    ctrl_click(show_links(("./inner/..", None))[0])
    until(
        "native file manager received the parent folder",
        lambda: len(activated_files.read_text().splitlines()) == 2,
    )
    assert activated_files.read_text().splitlines()[-1] == str(where)

    if shutil.which("tesseract"):
        installer = where / "fixture.deb"
        installer.write_bytes(b"fixture")
        ctrl_click(show_uri(installer.as_uri()))
        until(
            "installer confirmation is visible",
            lambda: {"executable", "installer?"}
            <= {word for word, _, _ in settings_words(window, x)},
        )
        assert len(activated_files.read_text().splitlines()) == 2
        cancel = next(
            (px, py) for word, px, py in settings_words(window, x) if word == "cancel"
        )
        settings_click(x, *cancel)
        until(
            "installer confirmation was dismissed",
            lambda: "installer?"
            not in {word for word, _, _ in settings_words(window, x)},
        )
        assert len(activated_files.read_text().splitlines()) == 2

        proxy = root / "docker"
        proxy.symlink_to("/bin/sh")
        (point,) = show_links(
            ("link", chosen.as_uri()),
            suffix=f"; {shlex.quote(str(proxy))} -c 'read ignored'",
        )
        until(
            "nested shell is the foreground process",
            lambda: json.loads(rex("block", "call", *target, "process"))
            .get("foreground", {})
            .get("argv0", "")
            .endswith("/docker"),
        )
        ctrl_click(point)
        until(
            "nested shell was refused before any desktop file opened",
            lambda: "separate" in {word for word, _, _ in settings_words(window, x)},
        )
        assert len(activated_files.read_text().splitlines()) == 2
        dismiss = next(
            (px, py) for word, px, py in settings_words(window, x) if word == "ok"
        )
        settings_click(x, *dismiss)
        send("\x03")
        print(
            "PASS file links opened the source parent's folder and refused a nested shell",
            flush=True,
        )

    if shutil.which("tesseract"):
        check_theme_files(
            root, perform, x, key, window, titled_window, dismiss_window, until
        )


def check_theme_files(
    root, perform, display, key, workspace, titled_window, dismiss, until
):
    from prior_settings import settings_click, settings_words

    perform("client.setting.interface.appearance.scheme")
    settings = until("Appearance settings", lambda: titled_window("Rexorz Settings"))
    settings.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)
    display.sync()

    def find_word(name, top, bottom):
        return next(
            (
                (x, y)
                for word, x, y in settings_words(settings, display)
                if word == name and x > 220 and top < y < bottom
            ),
            None,
        )

    def point(name, top=0, bottom=320):
        return until(f"{name} theme control", lambda: find_word(name, top, bottom))

    def choose(name, top=0, bottom=320):
        settings_click(display, *point(name, top, bottom))

    def replace(x, y, value):
        subprocess.run(
            ["xclip", "-selection", "clipboard", "-i"], input=value.encode(), check=True
        )
        settings_click(display, x, y)
        key("Control_L", "a")
        key("Control_L", "v")

    def pixel(x, y):
        return (
            ImageGrab.grab((x, y, x + 1, y + 1), xdisplay=display.get_display_name())
            .convert("RGB")
            .getpixel((0, 0))
        )

    def scroll(button, count):
        for _ in range(count):
            settings_click(display, settings.get_geometry().width - 70, 640, button)

    def preview_point():
        _, y = point("preview", 150, 260)
        return settings.get_geometry().width - 100, int(y) + 85

    def set_hex(hex_color):
        x, y = point("hex", 360, 680)
        replace(x + 55, y, hex_color)

    def save_theme():
        _, y = point("name", 50, 155)
        settings_click(display, settings.get_geometry().width - 95, y + 31)

    prefs = root / "rexorz" / "preferences.json"
    themes = prefs.with_name("themes")

    def draft_background(hex_color):
        settings_click(display, *preview_point())
        point("background", 330, 520)
        set_hex(hex_color)
        color = tuple(bytes.fromhex(hex_color[1:]))
        fill = preview_point()
        until(f"theme editor preview uses {hex_color}", lambda: pixel(*fill) == color)

    def extended_index():
        match = find_word("index", 55, 688)
        if match is None:
            scroll(5, 4)
        return match

    def active_theme():
        data = json.loads(prefs.read_text())
        return next(
            (
                data[key]
                for key in ("light_theme", "dark_theme")
                if (data.get(key) or "").startswith("imported-")
            ),
            None,
        )

    choose("edit", 110)
    point("edit", 0, 40)
    draft_background("#d2e5f7")
    key("Alt_L", "Left")
    point("export")
    assert not list(themes.glob("*.json")), "back navigation saved the draft"

    choose("edit", 110)
    point("edit", 0, 40)
    name_x, name_y = point("name", 50, 155)
    replace(name_x + 95, name_y + 30, "Studio Blue")
    draft_background("#d2e5f7")
    index_x, index_y = until("extended palette index control", extended_index)
    replace(index_x + 95, index_y, "42")
    scroll(4, 30)
    point("cube", 350, 500)
    set_hex("#33b97c")
    save_theme()
    until("theme preferences saved", prefs.exists)
    created = until("saved custom theme selected", active_theme)
    saved = json.loads((themes / f"{created}.json").read_text())
    assert saved["name"] == "Studio Blue" and saved["background"] == "#d2e5f7", saved
    assert saved["palette"].split()[42] == "33b97c"

    exported = root / "Editable Theme.conf"
    (root / "save.json").write_text(json.dumps(str(exported)))
    choose("export")
    until("theme exported through the file portal", exported.exists)
    lines = exported.read_text().splitlines()
    assert sum(line.startswith("palette = ") for line in lines) == 256
    assert any(line.startswith("cursor-color = #") for line in lines)
    assert "background = #d2e5f7" in lines and "palette = 42=#33b97c" in lines
    custom = root / "Midnight Workshop.conf"
    custom.write_text(
        "\n".join(
            "background = #172135"
            if line.startswith("background = ")
            else "foreground = #e3edf9"
            if line.startswith("foreground = ")
            else line
            for line in lines
        )
        + "\n"
    )
    (root / "choose.json").write_text(json.dumps([str(custom)]))
    choose("import")
    theme = until(
        "the edited theme is selected",
        lambda: (value := json.loads(prefs.read_text())).get("appearance") == "dark"
        and value.get("dark_theme", "").startswith("imported-")
        and value["dark_theme"],
    )
    assert theme != created
    saved_path = themes / f"{theme}.json"
    saved = json.loads(saved_path.read_text())
    assert saved["name"] == "Midnight Workshop" and saved["background"] == "#172135"
    choose("edit", 110)
    point("edit", 0, 40)
    draft_background("#152c3e")
    save_theme()
    until(
        "existing custom theme updated in place",
        lambda: json.loads(saved_path.read_text())["background"] == "#152c3e",
    )
    assert len(list(themes.glob("*.json"))) == 2
    assert json.loads(prefs.read_text())["dark_theme"] == theme
    dismiss(settings)
    until("Appearance settings closed", lambda: not titled_window("Rexorz Settings"))
    workspace.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    until(
        "open terminal repainted with edited custom theme",
        lambda: pixel(800, 490) == (21, 44, 62),
    )
    print(
        "PASS theme editor live preview, cancel, saved copy, extended color, import/export and live update in place",
        flush=True,
    )


if __name__ == "__main__" and sys.argv[1] == "--portal":
    portal(Path(sys.argv[2]))
