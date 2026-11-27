"""Render real server-owned tunnel blocks in a workspace."""

import json

from prior_settings import settings_words


def check_tunnel_renderer(
    directory, rex, session, workspace, close_window, display, until
):
    def add_tunnel(kind, options):
        request = {
            "direction": "horizontal",
            "side": "after",
            "focus": True,
            "layout": {
                "block": {
                    "flavor": f"com.superlogical.tunnel.{kind}",
                    "options": options,
                }
            },
        }
        return json.loads(
            rex("api", "call", "-s", session, "session.new_split", json.dumps(request))
        )["block_ids"][0]

    for kind, title, options, address_keys in (
        (
            "dial",
            "local tcp forward",
            {"host": "127.0.0.1", "port": 8124, "client_address": "127.0.0.1:8125"},
            ("target", "client_address"),
        ),
        (
            "listen",
            "remote tcp forward",
            {"address": "127.0.0.1", "port": 0, "client_target": "127.0.0.1:8126"},
            ("address", "client_target"),
        ),
    ):
        block = add_tunnel(kind, options)
        info = json.loads(
            rex(
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.tunnel.info",
                json.dumps({"block_id": block, "args": {}}),
            )
        )
        assert info["flavor"] == kind and info["connections"] == 0, info
        expected = [title, *(info[key] for key in address_keys)]
        process, window = workspace("--session", session)

        def text(window=window):
            return " ".join(word for word, _, _ in settings_words(window, display))

        def has_card(expected=expected):
            visible = text()
            return all(value in visible for value in expected)

        try:
            until(f"rendered {kind} tunnel and server endpoints", has_card)
        except AssertionError:
            print("Expected:", expected)
            print("Rendered text:", repr(text()))
            print(
                "Desktop log:", (directory / "desktop.log").read_text(errors="replace")
            )
            raise
        close_window(process, window)
        if kind == "dial":
            session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
    print(
        "PASS real dial and listen tunnel blocks render their server-provided endpoints"
    )
