"""Check the host actions in the running native workspace and on its private server."""

import json
import os
import shutil
import socket
import subprocess
import sys
from pathlib import Path

from PIL import ImageGrab
from Xlib import X, XK
from Xlib.ext import xtest

from prior_settings import settings_click, settings_words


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
    perform("client.pair_device")
    pair = until(
        "Pair Device window for disabled Tailscale",
        lambda: titled_window("Pair Device"),
    )
    pair.configure(x=0, y=0, width=420, height=445, stack_mode=X.Above)
    x.sync()

    def pairing_close_button():
        words = {
            word: (px, py)
            for word, px, py in settings_words(pair, x)
            if px < 420 and py < 445
        }
        if "refresh" in words and "close" in words:
            return words["close"]

    def escape_pairing():
        escape = x.keysym_to_keycode(XK.string_to_keysym("Escape"))
        xtest.fake_input(x, X.KeyPress, escape)
        xtest.fake_input(x, X.KeyRelease, escape)
        x.sync()

    if shutil.which("tesseract"):
        settings_click(
            x,
            *until("visible Close button in the pairing dialog", pairing_close_button),
        )
    else:
        pair.set_input_focus(X.RevertToParent, X.CurrentTime)
        escape_pairing()
    until("pairing window closed", lambda: not titled_window("Pair Device"))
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

    # Reproduce the documented HTTPS-ready response in a second client only.
    # The transport, native UI, QR encoder and independent decoder all run normally.
    if not shutil.which("zbarimg"):
        print("SKIP QR pixel decoding: zbarimg is unavailable", file=sys.stderr)
        return
    stubdir = directory / "ready-tailnet"
    stubdir.mkdir()
    installed_rex = shutil.which("rex")
    stub = stubdir / "rex"
    url = "https://rex.fixture.ts.net"
    status = {
        "tailscale": {
            "state": "running",
            "https": {"state": "available", "url": url},
            "auth_url": "https://login.invalid/secret",
        }
    }
    stub.write_text(
        "#!/usr/bin/python3\nimport os, sys\n"
        "if sys.argv[-3:] == ['api','call','server.status']:\n"
        f"    print({json.dumps(status)!r}); sys.exit(0)\n"
        f"os.execv({installed_rex!r}, [{installed_rex!r}, *sys.argv[1:]])\n"
    )
    stub.chmod(0o700)
    env = {**os.environ, "PATH": str(stubdir) + os.pathsep + os.environ["PATH"]}
    with (directory / "qr-client.log").open("wb") as output:
        client = subprocess.Popen(
            [binary, "--socket", directory / "server.sock", "--session", session],
            env=env,
            cwd=directory,
            stdout=output,
            stderr=output,
        )
    try:

        def selected():
            clients = json.loads(
                rex("api", "call", "client.list", '{"kinds":["app"]}')
            )["clients"]
            return next(
                (
                    c["client_id"]
                    for c in clients or []
                    if c["principal"].get("pid") == client.pid
                ),
                None,
            )

        cid = until("second GUI workspace", selected)
        rex("-C", cid, "do", "-s", session, "client.pair_device")
        ready = until("ready pairing window", lambda: titled_window("Pair Device"))
        ready.configure(x=0, y=0, width=420, height=445, stack_mode=X.Above)
        ready.set_input_focus(X.RevertToParent, X.CurrentTime)
        x.sync()
        png = directory / "pair-qr.png"

        def decoded():
            ImageGrab.grab(xdisplay=os.environ["DISPLAY"]).save(png)
            out = subprocess.run(
                ["zbarimg", "--quiet", "--raw", png],
                capture_output=True,
                text=True,
                timeout=3,
            )
            return out.stdout.strip() == url

        until("native QR decodes as the exact Rex HTTPS address", decoded)
        escape_pairing()
        until(
            "Escape closes the pairing dialog with a ready QR code",
            lambda: not titled_window("Pair Device"),
        )
    finally:
        client.terminate()
        client.wait(timeout=5)
    workspace.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()


def still_selected(perform):
    try:
        perform("session.refresh")
    except subprocess.CalledProcessError:
        return False
    return True


def check_restart(perform, rex, config, directory, workspace, x, until):
    """Click cancellation and confirmation on the private server, after other workspace checks."""
    if not shutil.which("tesseract"):
        print("SKIP restart prompt clicks: tesseract is unavailable", file=sys.stderr)
        return
    import csv
    import io
    from Xlib.ext import xtest

    def status():
        return json.loads(rex("api", "call", "server.status"))["instance_id"]

    def button(text):
        image = ImageGrab.grab(xdisplay=os.environ["DISPLAY"])
        image = image.resize((image.width * 2, image.height * 2))
        png = directory / "restart-dialog.png"
        image.save(png)
        result = subprocess.run(
            ["tesseract", png, "stdout", "--psm", "11", "tsv"],
            capture_output=True,
            text=True,
            timeout=4,
        )
        lines = {}
        for word in csv.DictReader(io.StringIO(result.stdout), delimiter="\t"):
            if word.get("text", "").strip():
                line = tuple(word[k] for k in ("block_num", "par_num", "line_num"))
                lines.setdefault(line, []).append(word)
        for words in lines.values():
            if " ".join(word["text"] for word in words).strip() == text:
                first = words[0]
                return (
                    (int(first["left"]) + int(first["width"]) // 2) // 2,
                    (int(first["top"]) + int(first["height"]) // 2) // 2,
                )
        return None

    def click(text):
        pos = until(text + " button", lambda: button(text))
        xtest.fake_input(x, X.MotionNotify, x=pos[0], y=pos[1])
        xtest.fake_input(x, X.ButtonPress, 1)
        xtest.fake_input(x, X.ButtonRelease, 1)
        x.sync()

    # Other checks deliberately leave malformed Lua on disk. Return this private
    # fixture's launch configuration to the state in which its server was started.
    config.write_text("")
    before = status()
    workspace.configure(x=0, y=0, width=930, height=610, stack_mode=X.Above)
    workspace.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    perform("client.server.restart")
    click("Cancel")
    assert status() == before
    perform("client.server.restart")
    click("Restart Server")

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
