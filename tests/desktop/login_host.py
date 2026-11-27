"""Exercise the desktop against a disposable two-account Rex login server."""

import json
import subprocess

from Xlib import X

from prior_settings import settings_click


def check_login_host(
    directory, env, rex, workspace, display, client_id, key, until, skip
):
    address = env.get("REX_TEST_LOGIN_SERVER")
    if not address:
        skip("set REX_TEST_LOGIN_SERVER to the private fixture's 127.0.0.1:port")
    assert address.startswith("127.0.0.1:") and address[10:].isdigit(), address
    selected = f"http://rexalpha@{address}"
    default = f"http://{address}"

    def remote(endpoint, *args):
        return subprocess.check_output(
            ["rex", "--autostart=false", "--timeout", "4s", "-S", endpoint, *args],
            cwd=directory,
            env=env,
            text=True,
            timeout=6,
            stderr=subprocess.STDOUT,
        )

    assert json.loads(remote(default, "whoami", "--json"))["account"] == "rexbeta"
    assert json.loads(remote(selected, "whoami", "--json"))["account"] == "rexalpha"
    alpha = json.loads(remote(selected, "new", "--json", "--", "/bin/sh"))["session_id"]
    assert json.loads(remote(default, "whoami", "--json"))["session_count"] == 0

    label = f"rexalpha@{address}"
    (directory / "init.lua").write_text(f"""
rex.action {{name="cross_account_check", title="Cross Account Check", run=function()
    local target = rex.server({json.dumps(label)})
    local who = target.call("server.whoami")
    assert(who.account == "rexalpha", "routed to the wrong account")
    target.call("session.set_label", {{session_id={json.dumps(alpha)}, label="CrossLuaMarker"}})
end}}
""")
    rex("config", "reload")
    local = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
    process, window = workspace("--session", local)
    client = until("local app client", lambda: client_id(process.pid))
    rex("-C", client, "do", "-s", local, "client.host.discover")
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    for char in label:
        if char == "@":
            key("Shift_L", "2")
        elif char == ":":
            key("Shift_L", "semicolon")
        else:
            key("period" if char == "." else char)
    key("Return")

    # The address is the default saved label. Sending Enter while lookup is
    # pending has no effect and lets this wait for the asynchronous label sheet.
    def saved():
        key("Return")
        hosts = json.loads(rex("hosts", "--json"))["hosts"] or []
        return any(row["host"]["endpoints"][0].rstrip("/") == selected for row in hosts)

    until("discovery saved the requested account", saved)

    def has_app(endpoint):
        return bool(
            json.loads(
                remote(endpoint, "api", "call", "client.list", '{"kinds":["app"]}')
            )["clients"]
        )

    until("Rex registered the app with the selected account", lambda: has_app(selected))
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    geometry = window.get_geometry()
    settings_click(
        display, geometry.x + geometry.width // 2, geometry.y + geometry.height // 2
    )
    for char in "echo rightaccount":
        key("space" if char == " " else char)
    key("Return")
    until(
        "terminal data reached the selected account",
        lambda: "rightaccount"
        in remote(selected, "capture", "-s", alpha, "--trim").splitlines(),
    )
    assert not has_app(default)
    assert json.loads(remote(default, "whoami", "--json"))["session_count"] == 0
    print(
        "PASS native discovery saved account; control and terminal data reached rexalpha"
    )

    key("Super_L", "Shift_L", "p")
    for char in "switch host":
        key("space" if char == " " else char)
    key("Return")
    for char in "local":
        key(char)
    key("Return")

    assert "cross_account_check" in rex("api", "call", "client.keymap")

    def open_local_palette():
        try:
            rex("-C", client, "do", "-s", local, "client.palette.toggle")
        except subprocess.CalledProcessError:
            return False
        return True

    until("local app opened the command palette", open_local_palette)
    for char in "cross account check":
        key("space" if char == " " else char)
    key("Return")
    try:
        until(
            "local Lua action updated the selected account's session",
            lambda: "CrossLuaMarker" in remote(selected, "ls", "--json"),
        )
    except AssertionError:
        print("\n".join((directory / "server.log").read_text().splitlines()[-45:]))
        print("Saved host catalog:", rex("hosts", "--json"))
        raise
    assert "CrossLuaMarker" not in rex("ls", "--json")
    assert json.loads(remote(default, "whoami", "--json"))["session_count"] == 0
    print("PASS native Lua routed read and mutation to the named connected account")
