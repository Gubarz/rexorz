"""Exercise the installed terminal-browser Chromium release through a real Rex pane."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import shutil
import subprocess
import threading
import time

from PIL import ImageGrab
from Xlib import X
from Xlib.ext import xtest


PAGE = b"""<!doctype html>
<title>Rex inline browser</title>
<style>
  body {background:#17618f; color:white; height:300vh; font:20px sans-serif}
  button {background:#ef8c35; font:inherit; padding:12px; border:0}
  input {display:block; background:#4cbec0; font:inherit; margin-top:24px; border:0}
</style>
<h1>Rex inline browser</h1>
<button onclick="this.style.background='#6b29cc'; fetch('/clicked')">Click here</button>
<input aria-label="Test input"
  onkeydown="if(event.key==='Enter') fetch('/typed?text='+encodeURIComponent(this.value))">
<script>
  addEventListener('scroll', () => fetch('/scrolled'), {once:true});
  const size = () => fetch('/width/' + innerWidth);
  addEventListener('resize', size);
  size();
</script>
"""


def prepare_terminal_browser():
    from workspace import skip

    for dependency in ("terminal-browser", "gnome-keyring-daemon", "xclip"):
        if not shutil.which(dependency):
            skip(f"install {dependency} for the terminal-browser scenario")
    # Chromium can prompt for a new keyring in the fixture's disposable home.
    subprocess.run(
        ["gnome-keyring-daemon", "--unlock", "--components=secrets"],
        input=b"rex-browser-fixture",
        stdout=subprocess.DEVNULL,
        check=True,
        timeout=8,
    )


def check_terminal_browser(directory, perform, view, display, key, window, until):
    requests = []

    class Page(BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            self.send_response(200 if self.path == "/" else 204)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            if self.path == "/":
                self.wfile.write(PAGE)

        def log_message(self, *_args):
            pass

    def image():
        return ImageGrab.grab((0, 0, 930, 610), xdisplay=os.environ["DISPLAY"]).convert(
            "RGB"
        )

    def marker(color, left=470):
        pixels = image().load()
        return next(
            (
                (x, y)
                for y in range(115, 600)
                for x in range(left, 920)
                if pixels[x, y] == color
            ),
            None,
        )

    def click(point, button=1):
        x, y = point
        xtest.fake_input(display, X.MotionNotify, x=x, y=y)
        xtest.fake_input(display, X.ButtonPress, button)
        xtest.fake_input(display, X.ButtonRelease, button)
        display.sync()

    def browser_ready():
        result = subprocess.check_output(
            ["terminal-browser", "ls", "--all", "--json"], timeout=5
        )
        return any(browser["tabs"] for browser in json.loads(result)["browsers"])

    def latest_width():
        return next(
            (
                int(path.rsplit("/", 1)[1])
                for path in reversed(requests)
                if path.startswith("/width/")
            ),
            0,
        )

    with ThreadingHTTPServer(("127.0.0.1", 0), Page) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            shell = view()["focused_block_id"]
            perform("client.palette.toggle")
            for char in "open browser in split":
                key("space" if char == " " else char)
            key("Return")
            key("Escape")
            assert view()["focused_block_id"] == shell
            assert not browser_ready()
            perform("client.palette.toggle")
            for char in "open browser in split":
                key("space" if char == " " else char)
            key("Return")

            url = f"http://127.0.0.1:{server.server_port}/".encode()
            subprocess.run(["xclip", "-selection", "clipboard"], input=url, check=True)
            key("Control_L", "v")
            key("Return")
            browser = until(
                "the palette opened a browser split",
                lambda: (pane := view()["focused_block_id"]) != shell and pane,
            )
            split = view()["layers"][0]["layout"]["split"]
            assert (
                split["before"]["block_id"] == shell
                and split["after"]["block_id"] == browser
            )
            until("terminal-browser registered its tab", browser_ready)

            window.set_input_focus(X.RevertToParent, X.CurrentTime)
            display.sync()
            until(
                "the Rex address field opened the page directly",
                lambda: "/" in requests,
            )
            until(
                "Chromium page pixels rendered in the terminal",
                lambda: marker((23, 97, 143)),
            )
            perform("client.setting.interface.active_panes.fade", value="off")

            x, y = until("web button pixels", lambda: marker((239, 140, 53)))
            click((x + 15, y + 12))
            until("web click reached Chromium", lambda: "/clicked" in requests)
            until(
                "web button repainted after the click", lambda: marker((107, 41, 204))
            )
            x, y = until("web input pixels", lambda: marker((76, 190, 192)))
            click((x + 12, y + 8))
            for char in "rexworks":
                key(char)
            key("Return")
            until(
                "Chromium received typed input",
                lambda: "/typed?text=rexworks" in requests,
            )
            click((600, 360), button=5)
            until("Chromium received the wheel event", lambda: "/scrolled" in requests)

            original = until("the page reported its initial width", latest_width)
            xtest.fake_input(display, X.MotionNotify, x=465, y=300)
            xtest.fake_input(display, X.ButtonPress, 1)
            display.sync()
            try:
                for x in range(475, 575, 10):
                    xtest.fake_input(display, X.MotionNotify, x=x, y=300)
                    display.sync()
                    time.sleep(0.015)
            finally:
                xtest.fake_input(display, X.ButtonRelease, 1)
                display.sync()
            until(
                "Chromium adapted to the narrower pane",
                lambda: 0 < latest_width() < original - 40,
            )
            until(
                "page repainted after resizing", lambda: marker((23, 97, 143), left=580)
            )
            print(
                "PASS opened Chromium from Rex and verified navigation, click, keyboard, wheel and resize",
                flush=True,
            )
        except Exception:
            image().save(directory / "terminal-browser-failure.png")
            print("Browser fixture requests:", requests, flush=True)
            raise
        finally:
            subprocess.run(
                ["terminal-browser", "shutdown"], capture_output=True, timeout=10
            )
            server.shutdown()
