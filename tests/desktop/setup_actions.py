"""Check the documented workspace setup actions against a disposable Rex account."""

import json
import os
import subprocess
import time
from pathlib import Path
from Xlib import X


def check_setup_actions(
    rex, client, session, directory, window, x, key, read_clipboard, until
):
    def focus():
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()

    check_native_setup_actions(
        rex, client, session, directory, key, lambda: read_clipboard(x), focus, until
    )


def check_native_setup_actions(
    rex, client, session, directory, key, clipboard, focus, until, focus_detached=None
):
    # Agent setup must run only in the isolated HOME created by this harness.
    assert Path(os.environ["HOME"]).resolve() == directory.resolve()

    def perform(name, sid=session, cid=client, **args):
        return rex("-C", cid, "do", "-s", sid, name, "--args", json.dumps(args))

    def snapshot(sid=session):
        return json.loads(rex("api", "call", "-s", sid, "session.view"))

    def clients():
        return {
            c["client_id"]
            for c in (
                json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
                    "clients"
                ]
                or []
            )
            if c.get("connection_state") != "lost"
        }

    def type_text(text):
        for char in text:
            key("space" if char == " " else char)

    def active(view):
        return next(
            w for w in view["windows"] if w["window_id"] == view["active_window_id"]
        )

    # Only the selected tab leaves its native window. The original PTY and
    # window ID remain on the server and the second client releases them on close.
    base = active(snapshot())
    previous = clients()
    perform("client.tab.move_to_new_window")
    second = until(
        "detached tab has its own desktop client",
        lambda: next(iter(clients() - previous), None),
    )
    if focus_detached:
        focus_detached()
    perform("pane.copy_id", cid=second)
    assert clipboard() == base["focused_block_id"]
    assert active(snapshot())["window_id"] == base["window_id"]

    previous_tabs = {w["window_id"] for w in snapshot()["windows"]}
    perform("client.tab.new", cid=second)
    (created,) = (
        w for w in snapshot()["windows"] if w["window_id"] not in previous_tabs
    )
    assert active(snapshot())["window_id"] == base["window_id"]
    perform("pane.copy_id", cid=second)
    assert clipboard() == created["focused_block_id"]
    perform("client.tab.previous", cid=second)
    perform("pane.copy_id", cid=second)
    assert clipboard() == base["focused_block_id"]
    perform("client.tab.next", cid=second)
    perform("client.tab.close", cid=second)
    until(
        "only the new tab closed",
        lambda: {w["window_id"] for w in snapshot()["windows"]} == previous_tabs,
    )
    perform("pane.copy_id", cid=second)
    assert clipboard() == base["focused_block_id"]
    print("PASS detached window creates, selects and closes its own tabs", flush=True)

    perform("client.window.close", cid=second)
    until("detached window closed", lambda: second not in clients())
    focus()
    perform("pane.copy_id")
    assert clipboard() == base["focused_block_id"]

    # Record a real keyboard shortcut, verify the saved override and exercise it.
    config = directory / "init.lua"
    before = config.read_bytes()
    perform("client.shortcuts.edit")
    type_text("new tab")
    key("Return")
    key("Return")
    key("Control_L", "F10")
    key("Return")
    shortcuts = directory / "rexorz" / "shortcuts.json"
    until("recorded shortcut written", shortcuts.exists)
    assert {"keys": ["ctrl+f10"], "action": "client.tab.new"} in json.loads(
        shortcuts.read_text()
    )["bindings"]
    assert config.read_bytes() == before
    count = len(snapshot()["windows"])

    def pressed():
        if len(snapshot()["windows"]) > count:
            return True
        key("Control_L", "F10")
        time.sleep(0.06)
        return len(snapshot()["windows"]) > count

    until("recorded shortcut opens a server tab", pressed)

    first = active(snapshot())
    target = first["focused_block_id"]
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.set_window_label",
        json.dumps({"window_id": first["window_id"], "label": "navfixture"}),
    )
    perform("client.tab.goto", index=1)
    perform("pane.go_to")
    type_text("navfixture")
    key("Return")
    until(
        "classic navigator focused named tab",
        lambda: active(snapshot())["window_id"] == first["window_id"],
    )

    developer = "client.setting.developer.mode.enabled"
    experiment = "client.setting.developer.experimental.new_quick_switcher"
    perform(developer, value=True)
    perform(experiment, value=True)
    prefs = json.loads((directory / "rexorz" / "preferences.json").read_text())
    assert prefs["options"][developer] and prefs["options"][experiment]
    rex(
        "send",
        "-s",
        session,
        "-b",
        target,
        "printf '\\033]7501;state=working:app=navreporter\\007'; sleep 30\n",
    )
    until(
        "process record installed",
        lambda: any(
            r.get("effective_app") == "navreporter"
            for r in (
                json.loads(
                    rex(
                        "api",
                        "call",
                        "-s",
                        session,
                        "com.superlogical.terminal.program_status",
                        json.dumps({"block_id": target, "args": {}}),
                    )
                ).get("records")
                or []
            )
        ),
    )
    perform("client.tab.goto", index=1)
    perform("pane.go_to")
    type_text("navreporter")
    key("Return")
    until(
        "new switcher selects a reporting process",
        lambda: active(snapshot())["focused_block_id"] == target,
    )
    rex("send-key", "-s", session, "-b", target, "ctrl+c")
    perform(developer, value=False)
    try:
        perform(experiment, value=False)
    except subprocess.CalledProcessError:
        pass
    else:
        raise AssertionError(
            "disabled Developer Mode still permits experimental settings"
        )

    agent_settings = directory / ".claude" / "settings.json"
    agent_settings.parent.mkdir(exist_ok=True)
    agent_settings.write_text(json.dumps({"language": "english"}))
    perform("client.agents.setup")
    skill_files = [p for p in directory.rglob("SKILL.md") if p.parent.name == "rex"]
    assert skill_files
    agent_config = json.loads(agent_settings.read_text())
    assert agent_config["language"] == "english"
    commands = [
        hook.get("command", "")
        for group in agent_config["hooks"]["SessionStart"]
        for hook in group["hooks"]
        if hook["type"] == "command"
    ]
    assert any(
        "rex " in c and "session-start" in c and "--agent claude" in c for c in commands
    ), commands
    installed = {p: p.read_bytes() for p in [*skill_files, agent_settings]}
    perform("client.agents.setup")
    assert all(p.read_bytes() == data for p, data in installed.items())
    assert config.read_bytes() == before
    print("PASS action client.agents.setup", flush=True)

    def walk():
        for row in json.loads(rex("ls", "--json"))["sessions"]:
            for tab in snapshot(row["session_id"])["windows"]:
                for layer in tab["layers"]:
                    for block in layer["blocks"] or []:
                        if block["creator_name"] == "com.superlogical.onboarding":
                            return row["session_id"], block["block_id"]

    perform("client.onboarding")
    tour, block = until("onboarding session with its native Rex block", walk)
    perform("client.onboarding", sid=tour)
    assert walk() == (tour, block)
    args = json.dumps({"block_id": block, "args": {}})
    assert (
        json.loads(
            rex("api", "call", "-s", tour, "com.superlogical.onboarding.state", args)
        )["generation"]
        >= 0
    )
    perform("session.close", sid=tour)
    until("only onboarding session destroyed", lambda: not walk())
    assert active(snapshot())["focused_block_id"] == target
