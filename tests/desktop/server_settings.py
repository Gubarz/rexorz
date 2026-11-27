"""Exercise the Server settings against a disposable local Rex server."""

import json
import socket

from Xlib import X
from prior_settings import settings_click, settings_words


def check_server_settings(
    rex, perform, display, key, titled_window, dismiss_window, until
):
    def tailscale():
        return json.loads(rex("api", "call", "server.status"))["tailscale"]

    assert tailscale()["state"] == "disabled"
    perform("client.settings")
    settings = until("Rexorz Settings window", lambda: titled_window("Rexorz Settings"))
    settings.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)
    display.sync()

    def word(label, side):
        return next(
            (
                (x, y)
                for text, x, y in settings_words(settings, display)
                if text == label and (x > 218) == (side == "content")
            ),
            None,
        )

    def click(label, side="content"):
        settings_click(display, *until(label, lambda: word(label, side)))

    def scroll(button):
        for _ in range(10):
            settings_click(display, 792, 646, button)

    def seek_serving_toggle():
        if point := word("serve", "content"):
            return point
        settings_click(display, 792, 646, 4)
        return None

    click("server", "sidebar")
    until(
        "Server settings reports the live protocol",
        lambda: word("compatibility", "content"),
    )
    version = json.loads(rex("api", "call", "server.version"))["rex_version"]
    until("Server settings reports the live version", lambda: word(version, "content"))
    until("Server status completed", lambda: word("connected", "content"))
    print(
        "PASS native Settings shows connected server status, API compatibility and installed version"
    )
    click("manage")
    until(
        "Installed version is visible in Server Versions",
        lambda: word(version, "content"),
    )
    until(
        "The existing Rex installation owns updates", lambda: word("manager", "content")
    )
    assert (
        word("check", "content") is None
    ), "The app offered to install over the existing Rex"
    settings_click(display, 540, 300, button=8)
    until("Back returned to Server Settings", lambda: word("compatibility", "content"))
    print(
        "PASS native Server Versions defers to the existing installation and supports Back"
    )

    with socket.socket() as control:
        control.bind(("127.0.0.1", 0))
        control.listen()
        port = control.getsockname()[1]
        scroll(5)
        click("control")
        x, y = until("control server editor", lambda: word("apply", "content"))
        settings_click(display, x + 50, y - 29)
        for char in f"http://127.0.0.1:{port}":
            if char == ":":
                key("Shift_L", "semicolon")
            else:
                key({"/": "slash", ".": "period"}.get(char, char))
        key("Return")
        until("control server editor applied", lambda: not word("apply", "content"))
        settings_click(display, *until("Serve over Tailscale", seek_serving_toggle))
        active = until(
            "Tailscale enabled by Settings",
            lambda: value if (value := tailscale())["state"] != "disabled" else None,
        )
        assert active["control_url"] == f"http://127.0.0.1:{port}", active
        click("serve")
        until(
            "Tailscale disabled by Settings", lambda: tailscale()["state"] == "disabled"
        )
    dismiss_window(settings)
    print(
        "PASS native Settings enabled and disabled Tailscale with a private custom control URL"
    )
