"""Check the host actions in the running native workspace and on its private server."""

import json
import os
import shutil
import socket
import subprocess
import sys
from pathlib import Path

from Xlib import X


def check_host_actions(
    binary,
    directory,
    perform,
    rex,
    session,
    x,
    workspace,
    titled_window,
    dismiss,
    until,
):
    root = x.screen().root
    pid_atom = x.intern_atom("_NET_WM_PID")

    def owned(pid):
        result = []
        for w in root.query_tree().children:
            prop = w.get_full_property(pid_atom, X.AnyPropertyType)
            if (
                prop
                and prop.value[0] == pid
                and w.get_attributes().map_state == X.IsViewable
            ):
                result.append(w)
        return result

    prefs = Path(os.environ["XDG_CONFIG_HOME"]) / "rexorz/preferences.json"
    agent_id = "client.setting.remote_hosts.ssh.agent"
    path_id = "client.setting.remote_hosts.ssh.custom_path"
    for action, value in [
        (path_id, str(directory / "custom-agent")),
        (agent_id, "Custom"),
    ]:
        perform(action, value=value)
        assert json.loads(prefs.read_text())["options"][action] == value
    perform(agent_id, value="System")
    original_pid = workspace.get_full_property(pid_atom, X.AnyPropertyType).value[0]
    previous = {w.id for w in owned(original_pid)}
    result = json.loads(perform("session.new.on_host", local=True))
    new_session = result["session_id"]
    assert new_session != session
    assert any(
        v["session_id"] == new_session
        for v in json.loads(rex("ls", "--json"))["sessions"]
    )
    client = next(
        row["client_id"]
        for row in json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
            "clients"
        ]
        if row["principal"].get("pid") == original_pid
    )

    def display_ready():
        try:
            rex("-C", client, "do", "-s", new_session, "session.refresh")
        except subprocess.CalledProcessError:
            return False
        return True

    until("new session selected in the existing workspace", display_ready)
    assert {w.id for w in owned(original_pid)} == previous
    rex("kill", new_session)
    until(
        "existing workspace returned to the original session",
        lambda: still_selected(perform),
    )
    workspace.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()

    with socket.socket() as server:
        server.bind(("127.0.0.1", 0))
        server.listen()
        server.settimeout(3)
        target = str(server.getsockname()[1])
        info = json.loads(perform("client.host.forward_port", target=target))
        local = int(info["url"].split(":")[-1].strip("/"))
        with socket.create_connection(("127.0.0.1", local), timeout=3) as client:
            client.sendall(b"from-client")
            conn, _ = server.accept()
            with conn:
                conn.settimeout(3)
                assert conn.recv(11) == b"from-client"
                conn.sendall(b"from-server")
                assert client.recv(11) == b"from-server"
        perform("client.host.forward_port", close=info["url"])
        assert not rex("forward", "ls", "-s", session, "--quiet").strip()


def still_selected(perform):
    try:
        perform("session.refresh")
    except subprocess.CalledProcessError:
        return False
    return True


def check_restart(perform, rex, config, workspace, x, until):
    """Click cancellation and confirmation on the private server, after other workspace checks."""
    if not shutil.which("tesseract"):
        print("SKIP restart prompt clicks: tesseract is unavailable", file=sys.stderr)
        return
    from prior_settings import dialog_button, settings_click

    def status():
        return json.loads(rex("api", "call", "server.status"))["instance_id"]

    def click(text):
        pos = until(text + " button", lambda: dialog_button(text, "restart server"))
        settings_click(x, *pos)

    # Other checks deliberately leave malformed Lua on disk. Return this private
    # fixture's launch configuration to the state in which its server was started.
    config.write_text("")
    before = status()
    workspace.configure(x=0, y=0, width=930, height=610, stack_mode=X.Above)
    workspace.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    perform("client.setting.interface.appearance.scheme", value="dark")
    perform("client.server.restart")
    click("cancel")
    assert status() == before
    perform("client.server.restart")
    click("server")

    def restarted():
        try:
            return status() != before
        except subprocess.CalledProcessError:
            return False

    try:
        until("new Rex process after restart confirmation", restarted)
    finally:
        # The replacement is a detached Rex process. The surrounding test
        # already owns the original foreground child independently.
        if restarted():
            rex("api", "call", "server.stop")
