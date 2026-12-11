"""Check desktop relaunch against the same private server and X11 display."""

import json


def check_restore(rex, original, workspace, close_window, client_id, until):
    def api(session, method, **args):
        return json.loads(rex("api", "call", "-s", session, method, json.dumps(args)))

    def active_pane(session):
        return api(session, "session.view")["windows"][0]["focused_block_id"]

    def terminal_size(session, block):
        return api(session, "com.superlogical.terminal.size", block_id=block, args={})

    def open_session(expected, *args):
        process, window = workspace(*args, keep_geometry=True)
        client = until("workspace registration", lambda: client_id(process.pid))
        block = active_pane(expected)
        until(
            f"new window shows session {expected}",
            lambda: terminal_size(expected, block)["owner"] == client,
        )
        return process, window

    process, window = workspace()
    client = until("workspace registration", lambda: client_id(process.pid))
    saved = json.loads(rex("new", "saved", "--json"))["session_id"]
    rex(
        "-C",
        client,
        "do",
        "-s",
        original,
        "session.select",
        "--args",
        json.dumps({"session_id": saved}),
    )
    block = active_pane(saved)
    until(
        "selected session visible",
        lambda: terminal_size(saved, block)["owner"] == client,
    )
    columns = terminal_size(saved, block)["columns"]
    width, height = 748, 514
    window.configure(width=width, height=height)
    window.display.flush()
    until(
        "resize reached the terminal",
        lambda: terminal_size(saved, block)["columns"] < columns,
    )
    close_window(process, window)

    # Changing server focus distinguishes the saved desktop session from Rex's default.
    api(original, "session.focus_block", block_id=active_pane(original))
    process, window = open_session(saved)
    bounds = window.get_geometry()
    actual = (bounds.width, bounds.height)
    assert actual == (width, height), f"unexpected restored size {actual}"
    close_window(process, window)

    api(saved, "session.destroy")
    process, window = open_session(original)
    close_window(process, window)

    explicit = json.loads(rex("new", "explicit", "--json"))["session_id"]
    process, window = open_session(explicit, "--session", explicit)
    close_window(process, window)
    print(
        "PASS restored window size, selected session, deleted session fallback and explicit override"
    )

    def check_last_tab(trigger):
        session = json.loads(rex("new", trigger, "--json", "--", "/bin/sh"))[
            "session_id"
        ]
        process, window = open_session(session, "--session", session)
        client = client_id(process.pid)
        setting = "client.setting.interface.tab_closing.last_tab"

        def action(name, **args):
            return rex(
                "-C", client, "do", "-s", session, name, "--args", json.dumps(args)
            )

        def close_last():
            if trigger == "shell-exit":
                rex(
                    "send",
                    "-s",
                    session,
                    "-b",
                    active_pane(session),
                    "--submit",
                    "exit",
                )
            else:
                action("client.tab.close")

        def windows():
            return api(session, "session.view").get("windows", [])

        if trigger == "tab-close":
            values = json.loads(action("client.settings.get"))["values"]
            assert (
                values.get(setting) == "keep_session"
            ), f"expected {setting} to default to keep_session"
        else:
            action(setting, value="keep_session")
        close_last()
        until(f"{trigger} keeps the empty session", lambda: not windows())
        action("client.tab.new")
        tabs = until("new tab in the same session", windows)
        assert len(tabs) == 1
        block = tabs[0]["focused_block_id"]
        until(
            "replacement terminal is active",
            lambda: terminal_size(session, block)["owner"] == client,
        )

        action(setting, value="close_session")
        close_last()
        until(
            f"{trigger} removes the empty session",
            lambda: session
            not in {
                s["session_id"] for s in json.loads(rex("ls", "--json"))["sessions"]
            },
        )
        assert api(original, "session.view")["windows"]
        close_window(process, window)

    check_last_tab("tab-close")
    check_last_tab("shell-exit")
    print("PASS last-tab policy for closing a tab and exiting its shell")
