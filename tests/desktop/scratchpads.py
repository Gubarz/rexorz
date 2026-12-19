"""Verify named floating shells through the desktop, across tabs and reattachment."""

import json


def check_scratchpads(rex, session, workspace, close_window, client_id, key, until):
    process, window = workspace("--session", session)

    def connect():
        return until(
            "scratchpad workspace registration", lambda: client_id(process.pid)
        )

    client = connect()

    def perform(action, **arguments):
        return rex(
            "-C", client, "do", "-s", session, action, "--args", json.dumps(arguments)
        )

    def snapshot():
        return json.loads(rex("api", "call", "-s", session, "session.view"))

    def scratchpad():
        for tab in snapshot()["windows"]:
            for layer in tab["layers"]:
                for block in layer["blocks"]:
                    if block["label"] == "Scratchpad · logs":
                        return tab, layer, block

    original = snapshot()["active_window_id"]
    perform("client.scratchpad.toggle")
    for char in "logs":
        key(char)
    key("Return")
    tab, layer, block = until("command palette creates a named scratchpad", scratchpad)
    assert tab["window_id"] == original
    assert layer["kind"] == "floating"
    pane = block["block_id"]
    original_layer = layer["layer_id"]
    assert tab["focused_block_id"] == pane
    target = ("-s", session, "-b", pane)
    rex("send", *target, "scratchcheck=still_running; echo marker-ready\n")
    until(
        "scratchpad shell received the sentinel variable",
        lambda: "marker-ready" in rex("capture", *target, "--trim"),
    )

    perform("client.scratchpad.toggle", name="logs")
    until(
        "scratchpad hides without closing",
        lambda: scratchpad()[1].get("state") == "minimized",
    )
    perform("client.tab.new")
    second = until(
        "another tab is active",
        lambda: candidate
        if (candidate := snapshot()["active_window_id"]) != original
        else None,
    )
    close_window(process, window)
    assert scratchpad()[2]["block_id"] == pane
    assert scratchpad()[1].get("state") == "minimized"

    process, window = workspace("--session", session)
    client = connect()
    until(
        "reattached to the other tab", lambda: snapshot()["active_window_id"] == second
    )
    perform("client.scratchpad.toggle")
    for char in "logs":
        key(char)
    key("Return")
    until(
        "picker recalls the original tab and pane",
        lambda: snapshot()["active_window_id"] == original
        and scratchpad()[0]["focused_block_id"] == pane,
    )
    _, restored, block = scratchpad()
    assert (
        restored["layer_id"] == original_layer and restored.get("state") != "minimized"
    )
    assert block["block_id"] == pane
    rex("send", *target, "printf 'persistent-%s\\n' \"$scratchcheck\"\n")
    until(
        "the original running shell retained its variable",
        lambda: "persistent-still_running"
        in rex("capture", *target, "--trim").splitlines(),
    )

    def first_tab():
        return next(
            tab for tab in snapshot()["windows"] if tab["window_id"] == original
        )

    underlying = next(
        layer for layer in first_tab()["layers"] if layer["kind"] == "tiled"
    )
    underlying_pane = underlying["blocks"][0]["block_id"]
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.focus_block",
        json.dumps({"block_id": underlying_pane}),
    )
    until(
        "underlying terminal is focused",
        lambda: first_tab()["focused_block_id"] == underlying_pane,
    )
    perform("pane.zoom")
    until(
        "underlying terminal is zoomed",
        lambda: first_tab().get("tiled_zoomed_block_id") == underlying_pane,
    )

    def quick_terminal():
        for layer in first_tab()["layers"]:
            for block in layer["blocks"]:
                if block["label"] == "Quick Terminal":
                    return layer, block

    key("Control_L", "Shift_L", "grave")
    quick_layer, quick_block = until("shortcut opens Quick Terminal", quick_terminal)
    quick = quick_block["block_id"]
    assert quick_layer["kind"] == "floating"
    assert first_tab()["tiled_zoomed_block_id"] == underlying_pane
    until(
        "Quick Terminal focused over the zoomed pane",
        lambda: first_tab()["focused_block_id"] == quick,
    )
    quick_target = ("-s", session, "-b", quick)
    rex("send", *quick_target, "QUICK_TEST=persisted\n")

    perform("rexorz.quick_scratchpad.toggle")
    until(
        "Quick Terminal hides", lambda: quick_terminal()[0].get("state") == "minimized"
    )
    assert first_tab()["tiled_zoomed_block_id"] == underlying_pane
    perform("rexorz.quick_scratchpad.toggle")
    until(
        "same Quick Terminal focused again",
        lambda: first_tab()["focused_block_id"] == quick,
    )
    assert quick_terminal()[1]["block_id"] == quick
    rex("send", *quick_target, "printf 'quick-%s\\n' \"$QUICK_TEST\"\n")
    until(
        "Quick Terminal shell survived hiding",
        lambda: "quick-persisted"
        in rex("capture", *quick_target, "--trim").splitlines(),
    )
    print("PASS Quick Terminal floats over zoom and keeps its shell", flush=True)
    close_window(process, window)
    print(
        "PASS scratchpad UI preserves the running named shell across tabs and reconnects",
        flush=True,
    )
