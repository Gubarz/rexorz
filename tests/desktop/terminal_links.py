"""Click terminal links using X11 and load the URL delivered to the desktop portal."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import shlex
import shutil
import subprocess
import tempfile
import threading
from urllib.parse import urlsplit

from PIL import ImageGrab
from Xlib import X, XK
from Xlib.ext import xtest


def link_color(osc8):
    return (92, 50, 143) if osc8 else (42, 98, 133)


def terminal_link_line(url, osc8=False, *, marker_color=None):
    rgb = ";".join(map(str, marker_color or link_color(osc8)))
    content = (
        f"\033]8;;{url}\033\\Open server in browser\033]8;;\033\\" if osc8 else url
    )
    return f"\033[48;2;{rgb}m{content}\033[0m"


def ctrl_click_terminal_link(
    window,
    display,
    directory,
    until,
    osc8=False,
    *,
    last_row=False,
    activation_log="activated",
    marker_color=None,
):
    root = display.screen().root
    window.configure(stack_mode=X.Above)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    color = marker_color or link_color(osc8)

    def link_position():
        origin = root.translate_coords(window, 0, 0)
        size = window.get_geometry()
        area = (origin.x, origin.y, origin.x + size.width, origin.y + size.height)
        screen = ImageGrab.grab(area, xdisplay=display.get_display_name()).convert(
            "RGB"
        )
        if not any(
            c == color and n > 30
            for n, c in screen.getcolors(screen.width * screen.height)
        ):
            return None
        pixels = screen.load()
        rows = range(screen.height)
        for row in reversed(rows) if last_row else rows:
            for column in range(screen.width):
                if pixels[column, row] == color:
                    return origin.x + column + 2, origin.y + row + (
                        -2 if last_row else 2
                    )

    x, y = until("colored link rendered in the terminal", link_position)
    log = directory / activation_log

    def activations():
        return log.read_text().splitlines() if log.exists() else []

    previous = len(activations())
    ctrl = display.keysym_to_keycode(XK.string_to_keysym("Control_L"))
    xtest.fake_input(display, X.MotionNotify, x=x, y=y)
    for kind, code in [
        (X.KeyPress, ctrl),
        (X.ButtonPress, 1),
        (X.ButtonRelease, 1),
        (X.KeyRelease, ctrl),
    ]:
        xtest.fake_input(display, kind, code)
        display.sync()

    def newly_opened():
        entries = activations()
        return entries[previous] if len(entries) > previous else None

    return until(
        "Ctrl-click delivered the new target to the desktop portal", newly_opened
    )


def browser_binary():
    return (
        shutil.which("chromium")
        or shutil.which("chromium-browser")
        or shutil.which("google-chrome")
    )


def browser_page(url, directory):
    address = urlsplit(url)
    assert address.scheme == "http" and address.hostname in (
        "localhost",
        "127.0.0.1",
        "::1",
    ), url
    with tempfile.TemporaryDirectory(dir=directory, prefix="browser-") as profile:
        result = subprocess.run(
            [
                browser_binary(),
                "--headless",
                "--disable-gpu",
                "--disable-background-networking",
                "--password-store=basic",
                "--no-first-run",
                "--no-proxy-server",
                "--user-data-dir=" + profile,
                "--dump-dom",
                url,
            ],
            capture_output=True,
            text=True,
            timeout=20,
        )
        assert result.returncode == 0, result.stderr
        return result.stdout


def check_local_link(directory, rex, session, window, display, until):
    requests = []

    class Page(BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(b"<p>Served by the local Rex workspace fixture</p>")

        def log_message(self, *args):
            pass

    with ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            route = "/from-terminal/" + "wrapped-path-" * 14 + "?source=local"
            url = f"http://127.0.0.1:{server.server_port}{route}#section"
            script = directory / "local-link.txt"
            script.write_text("Serving on " + terminal_link_line(url) + "\n")
            rex("send", "-s", session, "cat " + shlex.quote(str(script)) + "\n")
            opened = ctrl_click_terminal_link(window, display, directory, until)
            assert opened == url, opened
            assert (
                ctrl_click_terminal_link(
                    window, display, directory, until, last_row=True
                )
                == url
            )
            assert "Served by the local Rex workspace fixture" in browser_page(
                opened, directory
            )
            assert route in requests, requests
            assert not rex("forward", "ls", "-s", session, "--quiet").strip()
        finally:
            server.shutdown()
