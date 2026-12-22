"""Exercise the Server settings against a disposable local Rex server."""

import json
import socket
from urllib.parse import urlsplit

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
                if text == label
                and (x > 218) == (side == "content")
                and (label != "apply" or x < 400)
            ),
            None,
        )

    def click(label, side="content"):
        settings_click(display, *until(label, lambda: word(label, side)))

    def seek(label, button):
        if point := word(label, "content"):
            return point
        for _ in range(3):
            settings_click(display, 792, 646, button)
        return None

    click("server", "sidebar")
    until(
        "Server settings reports the live protocol",
        lambda: word("compatibility", "content"),
    )
    build = json.loads(rex("api", "call", "server.version"))
    version = build["rex_version"]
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
        settings_click(
            display,
            *until("Control Server", lambda: seek("control", 5), seconds=20),
        )
        x, y = until("control server editor", lambda: seek("apply", 5))
        settings_click(display, x + 50, y - 29)
        control_url = f"http://127.0.0.1:{port}"
        for char in control_url:
            if char == ":":
                key("Shift_L", "semicolon")
            else:
                key({"/": "slash", ".": "period"}.get(char, char))
        key("Return")
        until("control server editor applied", lambda: not word("apply", "content"))
        settings_click(
            display, *until("Serve over Tailscale", lambda: seek("serve", 4))
        )
        active = until(
            "Tailscale enabled by Settings",
            lambda: value if (value := tailscale())["state"] != "disabled" else None,
        )
        assert urlsplit(active["control_url"]) == urlsplit(control_url), active[
            "control_url"
        ]
        if build["api_revision"] >= 32:
            assert active["outbound"] is True, active
            if build["api_revision"] >= 57:
                until("Tailscale logout ready", lambda: seek("turn", 5))
            settings_click(
                display, *until("Outbound Tailscale", lambda: seek("outbound", 5))
            )
            until(
                "outbound routing disabled",
                lambda: not tailscale().get("outbound", False),
            )
        service = until("Serve over Tailscale", lambda: seek("serve", 4))
        settings_click(display, *service)
        until(
            "Tailscale disabled by Settings", lambda: tailscale()["state"] == "disabled"
        )
        if build["api_revision"] >= 57:
            # The hovered row's background can make OCR skip its label.
            display.screen().root.warp_pointer(10, 10)
            settings_click(
                display,
                *until("Serve over Tailscale", lambda: word("serve", "content")),
            )
            active = until(
                "Tailscale enabled again",
                lambda: value
                if (value := tailscale())["state"] != "disabled"
                else None,
            )
            assert not active.get("outbound", False), active
            settings_click(
                display,
                *until("Sign Out and Turn Off Tailscale", lambda: seek("turn", 5)),
            )
            until("Tailscale signed out", lambda: tailscale()["state"] == "disabled")
    dismiss_window(settings)
    print(
        "PASS native Settings enabled and disabled Tailscale with a private custom control URL"
    )
