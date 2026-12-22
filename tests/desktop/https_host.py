"""Attach through a certificate-checked TLS endpoint to a real Rex server."""

import json
import shutil
import socket
import subprocess

from Xlib import X

from harness import settled_grid, stop
from prior_settings import settings_click, settings_words, words


def check_https_host(
    binary,
    directory,
    env,
    launch,
    socket_path,
    rex,
    display,
    key,
    until,
    skip,
    titled_window,
    read_clipboard,
):
    for tool in ("openssl", "socat", "tesseract"):
        if not shutil.which(tool):
            skip("install " + tool + " for the native HTTPS host check")
    ca = directory / "test-ca.pem"
    ca_key = directory / "test-ca.key"
    cert = directory / "host.pem"
    secret = directory / "host.key"
    request = directory / "host.csr"
    extensions = directory / "host.ext"
    extensions.write_text("basicConstraints=CA:FALSE\nsubjectAltName=DNS:localhost\n")

    def openssl(*args):
        subprocess.run(
            ["openssl", *args],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            check=True,
        )

    openssl(
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-days",
        "1",
        "-subj",
        "/CN=Private Rex Test CA",
        "-out",
        ca,
        "-keyout",
        ca_key,
    )
    openssl(
        "req",
        "-new",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-subj",
        "/CN=localhost",
        "-out",
        request,
        "-keyout",
        secret,
    )
    openssl(
        "x509",
        "-req",
        "-in",
        request,
        "-CA",
        ca,
        "-CAkey",
        ca_key,
        "-set_serial",
        "1",
        "-days",
        "1",
        "-extfile",
        extensions,
        "-out",
        cert,
    )
    env["SSL_CERT_FILE"] = str(ca)
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
    with (directory / "tls.log").open("wb") as output:
        proxy = launch(
            [
                "socat",
                f"OPENSSL-LISTEN:{port},bind=127.0.0.1,reuseaddr,fork,"
                f"verify=0,cert={cert},key={secret}",
                f"UNIX-CONNECT:{socket_path}",
            ],
            stdout=output,
            stderr=output,
        )

    def is_listening():
        assert proxy.poll() is None, "The local TLS proxy exited"
        with socket.socket() as probe:
            return probe.connect_ex(("127.0.0.1", port)) == 0

    until("private TLS endpoint", is_listening)
    rejected = subprocess.run(
        [binary, "--endpoint", f"https://127.0.0.1:{port}"],
        env=env,
        capture_output=True,
        timeout=12,
        text=True,
    )
    assert rejected.returncode and "TLS certificate" in rejected.stderr, rejected.stderr

    session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
    state = json.loads(rex("api", "call", "-s", session, "session.view"))
    block = next(
        tab["focused_block_id"]
        for tab in state["windows"]
        if tab["window_id"] == state["active_window_id"]
    )
    process = launch(
        [binary, "--endpoint", f"wss://localhost:{port}", "--session", session]
    )
    pid = display.intern_atom("_NET_WM_PID")

    def app_windows(owner):
        assert owner.poll() is None
        windows = []
        for window in display.screen().root.query_tree().children:
            prop = window.get_full_property(pid, X.AnyPropertyType)
            if (
                prop
                and prop.value[0] == owner.pid
                and window.get_attributes().map_state == X.IsViewable
            ):
                windows.append(window)
        return windows

    window = until("direct TLS workspace", lambda: app_windows(process))[0]

    def app_clients(server):
        clients = json.loads(server("api", "call", "client.list", '{"kinds":["app"]}'))[
            "clients"
        ]
        return {
            row["client_id"]
            for row in clients or []
            if row.get("connection_state") != "lost"
        }

    until("WSS workspace registered on the remote server", lambda: app_clients(rex))

    def terminal_size():
        return json.loads(
            rex(
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.terminal.size",
                json.dumps({"block_id": block, "args": {}}),
            )
        )

    settled_grid(window, display, terminal_size, until)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    geometry = window.get_geometry()
    settings_click(
        display, geometry.x + geometry.width // 2, geometry.y + geometry.height // 2
    )
    for char in "echo httpsworks":
        key(char if char != " " else "space")
    key("Return")
    until(
        "keyboard input reached the TLS terminal",
        lambda: "httpsworks" in rex("capture", "-s", session, "--trim").splitlines(),
    )
    print(
        "PASS verified WSS workspace registration, terminal I/O and hostname mismatch refusal"
    )
    key("Super_L", "comma")
    settings = until("remote settings", lambda: titled_window("Rexorz Settings"))
    settings.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)

    def server_tab():
        return next(
            (
                (x, y)
                for text, x, y in settings_words(settings, display)
                if text == "server" and x < 218
            ),
            None,
        )

    settings_click(display, *until("Server tab", server_tab))

    def remote_command():
        labels = settings_words(settings, display)
        if any("read-only" in text for text, _, _ in labels):
            assert not any(text == "serve" for text, _, _ in labels)
            copy = next(
                ((x, y) for text, x, y in labels if text == "copy" and x > 700), None
            )
            if copy:
                return copy
        settings_click(display, 740, 620, 5)
        return None

    settings_click(
        display, *until("read-only Tailscale command", remote_command, seconds=20)
    )
    until(
        "copy enable command",
        lambda: read_clipboard(display) == "rex server tailscale on",
    )
    assert (
        json.loads(rex("api", "call", "server.status"))["tailscale"]["state"]
        == "disabled"
    )
    print("PASS remote Tailscale copies a command without changing the server")
    stop(process)

    from custom_actions import prepare

    prepare(directory)
    runtime = directory / "local-runtime"
    runtime.mkdir(mode=0o700)
    env["REX_RUNTIME_DIR"] = str(runtime)
    local_socket = runtime / "server.sock"
    with (directory / "local-server.log").open("wb") as output:
        local_server = launch(
            [
                "rex",
                "server",
                "run",
                "--restore=false",
                "--listen",
                local_socket,
                "--state-dir",
                directory / "local-state",
                "--config",
                directory / "init.lua",
            ],
            stdout=output,
            stderr=output,
        )

    def local_ready():
        assert local_server.poll() is None, "The local Rex server exited"
        return local_socket.is_socket()

    until("independent local server", local_ready)

    def local_rex(*args):
        return subprocess.check_output(
            ["rex", "--autostart=false", "-S", local_socket, *args],
            env=env,
            cwd=directory,
            text=True,
            timeout=5,
        )

    local_instance = json.loads(local_rex("api", "call", "server.status"))[
        "instance_id"
    ]
    assert (
        local_instance != json.loads(rex("api", "call", "server.status"))["instance_id"]
    )
    local_session = json.loads(local_rex("new", "--json", "--", "/bin/sh"))[
        "session_id"
    ]
    local = launch([binary, "--socket", local_socket, "--session", local_session])
    origin = until(
        "local workspace for adding a saved TLS host", lambda: app_windows(local)
    )[0]

    def app_client():
        for ident in app_clients(local_rex):
            if "client.host.add" in local_rex("-C", ident, "actions", "--json"):
                return ident

    local_id = until("registered local client", app_client)
    origin.configure(stack_mode=X.Above)
    origin.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    remote_clients = app_clients(rex)
    local_rex("-C", local_id, "do", "-s", local_session, "client.host.add")
    endpoint = f"https://localhost:{port}"
    for char in f"localhost:{port}":
        if char == ":":
            key("Shift_L", "semicolon")
        else:
            key({"-": "minus", "/": "slash", ".": "period"}.get(char, char))
    key("Return")
    geometry = origin.get_geometry()
    center_x = geometry.x + geometry.width // 2
    label_region = (center_x - 200, geometry.y + 40, center_x + 200, geometry.y + 180)
    try:
        until(
            "host label prompt after address discovery",
            lambda: any(text == "rename" for text, _, _ in words(label_region, psm=11)),
        )
    except AssertionError:
        print("Host discovery picker:", words(label_region, psm=11))
        raise
    key("Control_L", "a")
    for char in "tlslab":
        key(char)
    key("Return")
    until(
        "the local workspace attached to the saved HTTPS host",
        lambda: app_clients(rex) - remote_clients,
    )
    assert [window.id for window in app_windows(local)] == [origin.id]
    catalog = json.loads(local_rex("hosts", "--json"))["hosts"]
    assert any(
        row["host"]["label"] == "tlslab"
        and row["host"]["endpoints"][0].rstrip("/") == endpoint
        for row in catalog
    ), catalog
    settled_grid(origin, display, terminal_size, until)
    print("PASS native Add Remote Host saved and attached HTTPS in the existing window")
    origin.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    settings_click(display, center_x, geometry.y + geometry.height // 2)
    for char in "echo savedworks":
        key(char if char != " " else "space")
    key("Return")
    until(
        "keyboard input from the local window reached the saved HTTPS terminal",
        lambda: "savedworks"
        in rex("capture", "-s", session, "-b", block, "--trim").splitlines(),
    )
    key("Control_L", "Alt_L", "7")
    until(
        "HTTPS action output returns to the originating terminal",
        lambda: "first-file" in rex("capture", "-s", session, "-b", block, "--trim"),
    )
    key("Control_L", "u")
    print("PASS HTTPS custom action downloaded its output file and pasted the result")
