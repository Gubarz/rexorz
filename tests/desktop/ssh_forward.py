"""Native SSH workspace forwarding, with independent client and server loopback networks.

Run with python3 tests/desktop/workspace.py target/debug/rexorz --ssh-forward.
"""

import html
import json
import os
from pathlib import Path
import pwd
import shlex
import shutil
import signal
import socket
import subprocess
import sys

from suites import trace_actions
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, build_opener, urlopen


def echo_service(port, side, requests=None):
    class Echo(BaseHTTPRequestHandler):
        def do_GET(self):
            if requests:
                with requests.open("a") as log:
                    print(self.path, file=log)
            if self.path == "/reader-redirect":
                self.send_response(302)
                self.send_header(
                    "Location",
                    f"http://{self.headers['Host']}/remote-reader?source=rex#work",
                )
                self.end_headers()
                return
            if self.path == "/second?source=osc8":
                self.send_response(302)
                self.send_header("Location", self.path + "&render=1")
                self.end_headers()
                return
            data = f"<html><body>{side} {html.escape(self.path)}</body></html>".encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/html; charset=utf-8")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        def log_message(self, *args):
            pass

    return ThreadingHTTPServer(("127.0.0.1", port), Echo)


def delayed_ssh_command(command, unavailable, *, limit_bandwidth=False):
    """Run sshd and ssh on their own loopback at roughly 30 ms ping RTT."""
    for tool in ("unshare", "ip", "tc", "ping"):
        if not shutil.which(tool):
            unavailable(f"install {tool} for the delayed SSH benchmark")
    namespace = ["unshare", "--map-current-user", "--net", "--keep-caps", "--"]
    if subprocess.run([*namespace, "true"], capture_output=True).returncode:
        unavailable("the delayed SSH benchmark needs unprivileged network namespaces")
    rate = " rate 20mbit" if limit_bandwidth else ""
    return [
        *namespace,
        "sh",
        "-ec",
        f"ip link set lo up || exit 77\ntc qdisc add dev lo root netem delay 15ms{rate} || exit 77\n"
        'ping -n -c 5 -i 0.05 127.0.0.1\nexec "$@"',
        "rex-ssh-netem",
        *command,
    ]


def start_ssh_desktop(
    binary,
    directory,
    cleanup,
    env,
    until,
    stop,
    skip,
    *,
    client_files=None,
    setup_session=None,
    block_args=(),
):
    for tool in ["sshd", "ssh-keygen", "ssh", "unshare", "ip"]:
        if not shutil.which(tool):
            skip(f"install {tool}")
    network = [
        "unshare",
        "-Urn",
        "--",
        "sh",
        "-ec",
        'ip link set lo up; exec "$@"',
        "sh",
    ]
    if client_files is not None:
        network = [
            "unshare",
            "-Urnm",
            "--",
            "sh",
            "-ec",
            'ip link set lo up; mount -t tmpfs tmpfs "$1"; shift; exec "$@"',
            "sh",
            client_files,
        ]
    if subprocess.run([*network, "true"], capture_output=True).returncode:
        skip("the SSH workspace test needs unprivileged Linux namespaces")

    def run(*argv):
        return subprocess.check_output(
            argv,
            env=env,
            cwd=directory,
            text=True,
            timeout=15,
            stderr=subprocess.STDOUT,
        )

    def start(label, *argv):
        with (directory / (label + ".log")).open("wb") as output:
            child = subprocess.Popen(
                argv, env=env, cwd=directory, stdout=output, stderr=output
            )
        cleanup.callback(stop, child)
        return child

    remote = directory / "remote.sock"
    config = directory / "init.lua"
    config.touch()
    start(
        "rex-server",
        *network,
        "rex",
        "server",
        "run",
        "--restore=false",
        "--listen",
        remote,
        "--state-dir",
        directory / "state",
        "--config",
        config,
        *block_args,
    )
    until("isolated Rex server socket", remote.exists)

    @trace_actions
    def rex(*args):
        return run("rex", "--autostart=false", "--timeout", "8s", "-S", remote, *args)

    session = (
        setup_session(rex)
        if setup_session
        else json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
    )

    user = pwd.getpwuid(os.getuid()).pw_name
    for name in ("hostkey", "identity"):
        run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", directory / name)
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        ssh_port = reservation.getsockname()[1]
    discovery = directory / "discovery"
    discovery.write_text(
        "#!/bin/sh\nprintf '%s\\n' 'rexorz: session ready'\nexec cat >/dev/null\n"
    )
    discovery.chmod(0o700)
    sshd_conf = directory / "sshd.conf"
    sshd_conf.write_text(f"""AddressFamily inet
ListenAddress 127.0.0.1
Port {ssh_port}
HostKey {directory}/hostkey
PidFile {directory}/sshd.pid
AuthorizedKeysFile {directory}/identity.pub
AllowUsers {user}
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
StrictModes no
ForceCommand {discovery}
""")
    start("sshd", shutil.which("sshd"), "-D", "-e", "-f", sshd_conf)
    until("private OpenSSH daemon", (directory / "sshd.pid").exists)
    known = directory / "known_hosts"
    known.write_text(
        f"[127.0.0.1]:{ssh_port} " + (directory / "hostkey.pub").read_text()
    )
    ssh_conf = directory / "ssh_config"
    ssh_conf.write_text(f"""Host 127.0.0.1
 IdentityFile {directory}/identity
 IdentitiesOnly yes
 IdentityAgent none
 StrictHostKeyChecking yes
 UserKnownHostsFile {known}
 GlobalKnownHostsFile /dev/null
""")
    record = directory / "ssh-processes"
    env["REX_TEST_SSH_RECORD"] = str(record)
    wrapper = directory / "ssh"
    command = shlex.join([shutil.which("ssh"), "-F", str(ssh_conf)])
    wrapper.write_text(
        """#!/bin/sh
if [ "$1" = -T ]; then
    for arg do
        if [ "${previous:-}" = -S ]; then
            printf '%s %s\\n' "$$" "$arg" >> "$REX_TEST_SSH_RECORD"
            break
        fi
        previous=$arg
    done
fi
"""
        + f'exec {command} "$@"\n'
    )
    wrapper.chmod(0o700)
    cleanup.callback(assert_ssh_closed, record)
    env["PATH"] = str(directory) + os.pathsep + env["PATH"]
    start(
        "portal",
        sys.executable,
        "-B",
        Path(__file__).with_name("file_actions.py"),
        "--portal",
        directory,
    )
    until("private desktop portal", (directory / "portal-ready").exists)
    desktop = start(
        "desktop",
        binary,
        "--ssh",
        f"ssh://{user}@127.0.0.1:{ssh_port}{remote}",
        "--session",
        session,
    )

    def registered():
        if desktop.poll() is not None:
            raise AssertionError((directory / "desktop.log").read_text())
        clients = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
            "clients"
        ]
        return clients[0]["client_id"] if clients else None

    until("desktop registration through SSH", registered)
    return rex, session, desktop, start


def assert_ssh_closed(record):
    assert record.exists(), "never attempted an SSH connection"
    for line in record.read_text().splitlines():
        pid, control = line.split(" ", 1)
        assert not Path("/proc", pid).exists(), f"OpenSSH PID {pid} survived"
        parent = Path(control).parent
        assert not parent.exists(), f"OpenSSH runtime survived: {parent}"


def ssh_workspace(
    binary,
    directory,
    cleanup,
    env,
    until,
    stop,
    skip,
    *,
    client_files=None,
    block_args=(),
):
    from Xlib import X, display

    rex, session, desktop, start = start_ssh_desktop(
        binary,
        directory,
        cleanup,
        env,
        until,
        stop,
        skip,
        client_files=client_files,
        block_args=block_args,
    )
    x = display.Display()
    cleanup.callback(x.close)
    root = x.screen().root
    pid_property = x.intern_atom("_NET_WM_PID")

    def visible():
        for window in root.query_tree().children:
            prop = window.get_full_property(pid_property, X.AnyPropertyType)
            if (
                prop
                and prop.value[0] == desktop.pid
                and window.get_attributes().map_state == X.IsViewable
            ):
                return window

    window = until("mapped SSH workspace", visible)
    window.configure(x=0, y=0, width=930, height=610)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    return rex, session, window, x, desktop, start


def check_ssh_forward(binary, directory, cleanup, env, until, stop, skip):
    from PIL import ImageGrab
    from Xlib import X, XK
    from Xlib.error import BadWindow
    from Xlib.ext import xtest
    from Xlib.protocol import event
    from terminal_links import (
        browser_binary,
        browser_page,
        ctrl_click_terminal_link,
        terminal_link_line,
    )

    if not browser_binary():
        skip("install Chromium or Google Chrome")
    desktop_service = echo_service(0, "desktop")
    cleanup.callback(desktop_service.server_close)
    threading.Thread(target=desktop_service.serve_forever, daemon=True).start()
    cleanup.callback(desktop_service.shutdown)
    target_port = desktop_service.server_port
    with urlopen(f"http://127.0.0.1:{target_port}", timeout=3) as response:
        assert b"desktop /" in response.read()

    # An outbound proxy must not intercept a private workspace listener.
    env.update(ALL_PROXY=f"http://127.0.0.1:{target_port}", NO_PROXY="", no_proxy="")
    rex, session, window, x, desktop, start = ssh_workspace(
        binary, directory, cleanup, env, until, stop, skip
    )
    ready = directory / "service-ready"
    rex(
        "new",
        "--json",
        "--",
        sys.executable,
        Path(__file__).resolve(),
        str(target_port),
        ready,
    )
    until("remote HTTP service on the same port as the desktop listener", ready.exists)
    previous = None
    for index, path in enumerate(["/app?source=ssh#first", "/second?source=osc8#next"]):
        target = f"http://localhost:{target_port}{path}"
        line = terminal_link_line(target, osc8=bool(index))
        output = directory / f"output-{index}"
        output.write_text("\x1b[2J\x1b[HListening on " + line + "\r\n")
        rex("send", "-s", session, "cat " + shlex.quote(str(output)) + "\n")
        opened = ctrl_click_terminal_link(window, x, directory, until, osc8=bool(index))
        url = urlsplit(opened)
        assert url.scheme == "http" and url.hostname in (
            "localhost",
            "127.0.0.1",
            "::1",
        ), opened
        assert url.port != target_port, "the desktop already owns the requested port"
        original = urlsplit(target)
        assert (url.path, url.query, url.fragment) == (
            original.path,
            original.query,
            original.fragment,
        ), opened
        page = browser_page(opened, directory)
        assert f"remote {url.path}?{url.query}" in page, (target, opened, page)
        forwards = rex("forward", "ls", "-s", session, "--quiet").splitlines()
        assert len(forwards) == 1, forwards
        if previous:
            assert previous == (url.netloc, forwards[0]), (
                previous,
                url.netloc,
                forwards,
            )
        previous = (url.netloc, forwards[0])
        print(
            f"Browser loaded remote {url.path}?{url.query} through {url.netloc}, {forwards[0]}",
            flush=True,
        )

    # The last OSC 8 target is first in Quick Look. A separate service is
    # listening at that exact URL on the desktop, so a successful local GET
    # cannot satisfy this assertion.
    requests = ready.with_suffix(".requests")
    route = url.path + "?" + url.query
    redirected = route + "&render=1"
    count = requests.read_text().splitlines().count(redirected)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    keys = [x.keysym_to_keycode(XK.string_to_keysym(s)) for s in ("Super_L", "y")]
    for key in keys:
        xtest.fake_input(x, X.KeyPress, key)
    for key in reversed(keys):
        xtest.fake_input(x, X.KeyRelease, key)
    x.sync()
    until(
        "Quick Look fetched the remote redirect",
        lambda: requests.read_text().splitlines().count(redirected) > count,
    )

    def preview_window():
        name = x.intern_atom("_NET_WM_NAME")
        for child in x.screen().root.query_tree().children:
            try:
                prop = child.get_full_property(name, X.AnyPropertyType)
                if (
                    prop
                    and prop.value == b"Quick Look"
                    and child.get_attributes().map_state == X.IsViewable
                ):
                    return child
            except BadWindow:
                continue

    preview = until("mapped Quick Look", preview_window)
    preview.configure(x=0, y=0, stack_mode=X.Above)
    preview.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()

    # The fixture HTML has no previewable title or paragraph. Find the Open
    # Link label on the third line, below the item header and URL.
    def open_label():
        shot = ImageGrab.grab((6, 52, 115, 130), xdisplay=x.get_display_name()).convert(
            "RGB"
        )
        background = shot.getpixel((0, 0))
        line_starts = []
        previous = -10
        for dy in range(shot.height):
            for dx in range(shot.width):
                if (
                    max(
                        abs(a - b)
                        for a, b in zip(
                            shot.getpixel((dx, dy)), background, strict=True
                        )
                    )
                    > 80
                ):
                    if dy > previous + 4:
                        line_starts.append((dx + 6, dy + 52))
                    previous = dy
                    break
        if len(line_starts) == 2:
            return line_starts[-1]

    point = until("Open Link control in the preview", open_label)
    opened_log = directory / "activated"
    opened_count = len(opened_log.read_text().splitlines())
    xtest.fake_input(x, X.MotionNotify, x=point[0], y=point[1])
    for kind in [X.ButtonPress, X.ButtonRelease]:
        xtest.fake_input(x, kind, 1)
    x.sync()
    until(
        "Quick Look Open Link reached the portal",
        lambda: len(opened_log.read_text().splitlines()) > opened_count,
    )
    preview_url = opened_log.read_text().splitlines()[-1]
    assert preview_url == opened, (preview_url, opened)
    assert "remote " + route in browser_page(preview_url, directory)
    print(
        "Quick Look followed the remote redirect and Open Link reused the workspace browser tunnel",
        flush=True,
    )
    preview.send_event(
        event.ClientMessage(
            window=preview,
            client_type=x.intern_atom("WM_PROTOCOLS"),
            data=(32, [x.intern_atom("WM_DELETE_WINDOW"), X.CurrentTime, 0, 0, 0]),
        )
    )
    x.sync()
    until("closed Quick Look", lambda: not preview_window())

    file = directory / "remote file.txt"
    file.write_text("Original remote content\n")
    output = directory / "remote-file-output"
    file_color = (48, 108, 73)
    output.write_text(
        "\x1b[2J\x1b[H"
        + terminal_link_line(file.as_uri(), osc8=True, marker_color=file_color)
        + "\r\n"
    )
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    rex("send", "-s", session, "cat " + shlex.quote(str(output)) + "\n")
    first = Path(
        ctrl_click_terminal_link(
            window,
            x,
            directory,
            until,
            osc8=True,
            activation_log="activated-files",
            marker_color=file_color,
        )
    )
    assert first != file and first.read_text() == file.read_text()
    first.write_text("Preserve my desktop edit\n")
    second = Path(
        ctrl_click_terminal_link(
            window,
            x,
            directory,
            until,
            osc8=True,
            activation_log="activated-files",
            marker_color=file_color,
        )
    )
    assert second not in (first, file) and second.read_text() == file.read_text()
    assert first.read_text() == "Preserve my desktop edit\n"
    print("PASS SSH terminal file opens preserved an edited download", flush=True)

    check_listener_lifetime(directory, rex, session, window, x, until)
    check_link_source_lifetime(directory, rex, session, window, x, until, target_port)

    window.send_event(
        event.ClientMessage(
            window=window,
            client_type=x.intern_atom("WM_PROTOCOLS"),
            data=(32, [x.intern_atom("WM_DELETE_WINDOW"), X.CurrentTime, 0, 0, 0]),
        )
    )
    x.sync()
    assert desktop.wait(6) == 0
    assert_ssh_closed(directory / "ssh-processes")

    def listener_closed():
        with socket.socket() as probe:
            return probe.connect_ex((url.hostname, url.port)) != 0

    try:
        until("closed local listener", listener_closed)
        until(
            "removed remote Rex tunnel block",
            lambda: not rex("forward", "ls", "-s", session, "--quiet").strip(),
        )
    except AssertionError:
        print(f"Local listener closed: {listener_closed()}", file=sys.stderr)
        print(rex("forward", "ls", "-s", session, "--json"), file=sys.stderr)
        raise

    from saved_host_picker import check_saved_host_picker

    address = desktop.args[desktop.args.index("--ssh") + 1]
    record = directory / "ssh-processes"
    previous = len(record.read_text().splitlines())

    def desktop_clients():
        response = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))
        return {
            client["client_id"]
            for client in response["clients"] or []
            if client.get("connection_state") != "lost"
        }

    before_hangup_client = desktop_clients()
    hung_up = start("desktop-hangup", binary, "--ssh", address, "--session", session)

    def connected_before_hangup():
        entries = record.read_text().splitlines()
        if len(entries) <= previous:
            return False
        control = Path(entries[-1].split(" ", 1)[1])
        if not control.with_name("rex.sock").is_socket():
            return False
        return bool(desktop_clients() - before_hangup_client)

    until("connected SSH workspace before hangup", connected_before_hangup)
    hung_up.send_signal(signal.SIGHUP)
    exit_code = hung_up.wait(3)
    assert exit_code == 128 + signal.SIGHUP, (
        exit_code,
        (directory / "desktop-hangup.log").read_text(),
    )
    assert_ssh_closed(record)

    check_saved_host_picker(binary, directory, env, start, rex, address, x, until)


def check_link_source_lifetime(directory, rex, session, window, display, until, port):
    from terminal_links import ctrl_click_terminal_link, terminal_link_line

    def view():
        return json.loads(rex("api", "call", "-s", session, "session.view"))

    def forwards():
        return set(rex("forward", "ls", "-s", session, "--quiet").splitlines())

    def active():
        state = view()
        return next(
            w for w in state["windows"] if w["window_id"] == state["active_window_id"]
        )

    def click_link(block):
        rex("send", "-s", session, "-b", block, f"cat {shlex.quote(str(output))}\n")
        opened = ctrl_click_terminal_link(window, display, directory, until)
        check_response(opened)
        return opened

    def check_response(url):
        with http.open(url, timeout=3) as response:
            assert b"remote /source-lifetime" in response.read()

    def released(url):
        target = urlsplit(url)
        with socket.socket() as probe:
            return probe.connect_ex((target.hostname, target.port)) != 0

    http = build_opener(ProxyHandler({}))
    output = directory / "link-source-lifetime"
    line = terminal_link_line(f"http://127.0.0.1:{port}/source-lifetime")
    output.write_text(f"\x1b[2J\x1b[H{line}\r\n")
    baseline = forwards()
    initial = active()["window_id"]
    rex(
        "window", "new", "-s", session, "Link lifetime", "--shell=none", "--", "/bin/sh"
    )
    tab = until(
        "link fixture tab", lambda: (w := active())["window_id"] != initial and w
    )
    tab_id = tab["window_id"]
    first = tab["focused_block_id"]
    rex("split", "-s", session, "-b", first, "--shell=none", "--", "/bin/sh")
    second = until(
        "link fixture split", lambda: (b := active()["focused_block_id"]) != first and b
    )

    opened = click_link(second)
    assert len(forwards() - baseline) == 1
    rex("block", "close", "-s", session, second)
    until(
        "closing the source pane released its forward",
        lambda: forwards() == baseline and released(opened),
    )

    opened = click_link(first)
    assert len(forwards() - baseline) == 1
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.focus_window",
        json.dumps({"window_id": initial}),
    )
    until(
        "link fixture tab is in the background",
        lambda: active()["window_id"] == initial,
    )
    check_response(opened)
    rex("window", "close", "-s", session, tab_id)
    until(
        "closing the source tab released its forward",
        lambda: forwards() == baseline and released(opened),
    )
    assert active()["window_id"] == initial
    print("PASS closing a link's pane or tab released its forward", flush=True)


def check_listener_lifetime(directory, rex, session, window, display, until):
    from Xlib import X, XK
    from Xlib.ext import xtest
    from terminal_links import ctrl_click_terminal_link, terminal_link_line

    http = build_opener(ProxyHandler({}))

    def key(*names):
        codes = [display.keysym_to_keycode(XK.string_to_keysym(name)) for name in names]
        for kind, sequence in ((X.KeyPress, codes), (X.KeyRelease, reversed(codes))):
            for code in sequence:
                xtest.fake_input(display, kind, code)
                display.sync()

    view = json.loads(rex("api", "call", "-s", session, "session.view"))
    tab = next(
        tab for tab in view["windows"] if tab["window_id"] == view["active_window_id"]
    )
    pane = tab["focused_block_id"]

    def listener_reported(port, *, present):
        result = json.loads(rex("block", "call", "-s", session, "-b", pane, "ports"))
        if result["status"] == "partial":
            return False
        assert result["status"] == "ok", result
        found = any(
            p["port"] == port and p["protocol"] == "tcp" for p in result["ports"]
        )
        return found == present

    def forwards():
        return set(
            rex("forward", "ls", "-s", session, "--quiet", "--short=false").splitlines()
        )

    def start_service(port, attempt):
        route = f"/lifecycle?run={attempt}"
        uri = f"http://localhost:{port}{route}#port"
        output = directory / f"listener-link-{attempt}"
        output.write_text("\x1b[2J\x1b[HServing " + terminal_link_line(uri) + "\r\n")
        ready = directory / f"listener-ready-{attempt}"
        cmd = shlex.join(
            [sys.executable, str(Path(__file__).resolve()), str(port), str(ready)]
        )
        rex(
            "send",
            "-s",
            session,
            "-b",
            pane,
            f"cat {shlex.quote(str(output))}; {cmd}\n",
        )
        until(
            "HTTP listener reported by its own terminal pane",
            lambda: ready.exists() and listener_reported(port, present=True),
        )
        return route

    baseline = forwards()
    # Reserve a free desktop port while starting the service in the isolated
    # remote loopback namespace, then release it before opening the link.
    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        port = reservation.getsockname()[1]
        route = start_service(port, 1)

    def released():
        try:
            connection = socket.create_connection(("localhost", port), timeout=1)
        except ConnectionRefusedError:
            return True
        connection.close()
        return False

    prior = None
    for attempt in (1, 2):
        if attempt == 2:
            route = start_service(port, attempt)
        opened = ctrl_click_terminal_link(window, display, directory, until)
        target = urlsplit(opened)
        assert target.scheme == "http" and target.hostname in (
            "localhost",
            "127.0.0.1",
            "::1",
        )
        assert target.port == port, (port, opened)
        assert (
            target.path + "?" + target.query == route and target.fragment == "port"
        ), opened
        with http.open(opened, timeout=3) as response:
            assert f"remote {route}".encode() in response.read(), opened
        current = forwards() - baseline
        assert len(current) == 1 and current != prior, (baseline, prior, current)
        prior = current
        key("Control_L", "c")
        until(
            "stopped service disappeared from terminal ports",
            lambda: listener_reported(port, present=False),
        )
        until(
            "service exit closed the tunnel and released the local port",
            lambda: forwards() == baseline and released(),
        )
    print(
        f"PASS remote service exposed on local port {port}, released on Ctrl+C, and reopened on restart",
        flush=True,
    )

    start_service(port, 3)

    def forward_picker():
        key("Super_L", "Shift_L", "p")
        for char in "forward port":
            key("space" if char == " " else char)
        key("Return")

    forward_picker()
    key("Return")  # Forward a port…
    for digit in str(port):
        key(digit)
    key("Return")
    manual = until(
        "manual picker created a forward",
        lambda: ids if len(ids := forwards() - baseline) == 1 else None,
    )
    with http.open(f"http://127.0.0.1:{port}/manual", timeout=3) as response:
        assert b"remote /manual" in response.read()
    assert (
        urlsplit(ctrl_click_terminal_link(window, display, directory, until)).port
        == port
    )
    key("Control_L", "c")
    until("manual target stopped", lambda: listener_reported(port, present=False))
    start_service(port, 4)
    with http.open(f"http://127.0.0.1:{port}/restarted", timeout=3) as response:
        assert b"remote /restarted" in response.read()
    assert forwards() == baseline | manual
    forward_picker()
    for digit in str(port):
        key(digit)
    key("Return")  # Stop forwarding the matching port
    until(
        "manual close removed just the requested forward",
        lambda: forwards() == baseline and released(),
    )
    print(
        f"PASS manual Forward Port used {port} and stayed open across its service restart",
        flush=True,
    )


if __name__ == "__main__":
    with echo_service(
        int(sys.argv[1]), "remote", Path(sys.argv[2]).with_suffix(".requests")
    ) as service:
        Path(sys.argv[2]).touch()
        service.serve_forever()
