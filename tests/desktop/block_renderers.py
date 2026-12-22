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


def check_browser_filter(
    directory, rex, session, workspace, close_window, key, until, display
):
    folder = directory / "filter-test"
    folder.mkdir()
    (folder / "apple").touch()
    (folder / "berry").touch()
    split = {
        "direction": "horizontal",
        "side": "after",
        "focus": True,
        "layout": {
            "block": {
                "flavor": "com.superlogical.fs.browser",
                "options": {"working_dir": str(folder)},
            }
        },
    }
    block = json.loads(
        rex("api", "call", "-s", session, "session.new_split", json.dumps(split))
    )["block_ids"][0]
    process, window = workspace("--session", session)

    def listing():
        return rex("capture", "-s", session, "-b", block)

    def unfiltered():
        text = listing()
        return "apple" in text and "berry" in text

    def filtered():
        text = listing()
        return "apple" in text and "berry" not in text and "Filter: p" in text

    until(
        "rendered browser",
        lambda: any("apple" in word for word, _, _ in settings_words(window, display)),
    )
    until("browser listing", unfiltered)
    for shortcut in (("Control_L", "f"), ("slash",)):
        key(*shortcut)
        key("p")
        until(f"filter via {shortcut}", filtered)
        key("Escape")
        until("filter dismissed", unfiltered)
    close_window(process, window)
    print("PASS Ctrl+F and slash filter the focused browser and Escape clears it")
