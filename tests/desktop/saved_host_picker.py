"""Use the local workspace's real pickers to attach and create a session over SSH."""

import base64
import csv
import io
from pathlib import Path
import json
import re
import shlex
import subprocess
import time

from Xlib import X, XK
from Xlib.error import BadWindow
from Xlib.ext import xtest
from Xlib.protocol.event import ClientMessage
from PIL import ImageGrab, ImageOps
from suites import trace_actions


def check_saved_host_picker(
    binary,
    directory,
    env,
    start,
    remote,
    address,
    display,
    until,
    *,
    check_activity=False,
):
    if check_activity:
        from custom_actions import prepare

        prepare(directory)
        with (directory / "init.lua").open("a") as config:
            config.write(
                'rex.bind("ctrl+alt+j", "client.sidebar.activity.jump_blocked")\n'
            )
    runtime = directory / "local-runtime"
    runtime.mkdir(mode=0o700)
    env["REX_RUNTIME_DIR"] = str(runtime)
    socket = runtime / "server.sock"
    server = start(
        "picker-local-server",
        "rex",
        "server",
        "run",
        "--restore=false",
        "--listen",
        socket,
        "--state-dir",
        directory / "local-state",
        "--config",
        directory / "init.lua",
    )

    def local_ready():
        if server.poll() is not None:
            raise AssertionError((directory / "picker-local-server.log").read_text())
        return socket.exists()

    until("independent local server", local_ready)

    @trace_actions
    def local(*args):
        return subprocess.check_output(
            ["rex", "--autostart=false", "-S", socket, *args],
            env=env,
            stderr=subprocess.STDOUT,
            text=True,
            timeout=5,
        )

    def sessions(rex):
        return {s["session_id"] for s in json.loads(rex("ls", "--json"))["sessions"]}

    def clients(rex):
        rows = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
            "clients"
        ]
        return {
            r["client_id"] for r in rows or [] if r.get("connection_state") != "lost"
        }

    local_id = json.loads(local("new", "--json", "--", "/bin/sh"))["session_id"]
    local(
        "api",
        "call",
        "-s",
        local_id,
        "session.set_label",
        json.dumps({"label": "localfixture"}),
    )
    initial_remote = sessions(remote)
    assert initial_remote and local_id not in initial_remote
    desktop = start(
        "picker-local-desktop", binary, "--socket", socket, "--session", local_id
    )
    local_client = until(
        "local workspace registration", lambda: next(iter(clients(local)), None)
    )
    pid = display.intern_atom("_NET_WM_PID")

    def windows():
        mapped = {}
        for w in display.screen().root.query_tree().children:
            try:
                prop = w.get_full_property(pid, X.AnyPropertyType)
                if (
                    prop
                    and prop.value[0] == desktop.pid
                    and w.get_attributes().map_state == X.IsViewable
                ):
                    mapped[w.id] = w
            except BadWindow:
                continue
        return mapped

    origin = until(
        "mapped local workspace", lambda: next(iter(windows().values()), None)
    )

    def focus(window):
        window.configure(stack_mode=X.Above)
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        display.sync()

    def key(*names):
        codes = [display.keysym_to_keycode(XK.string_to_keysym(name)) for name in names]
        assert all(codes), names
        for event, seq in [(X.KeyPress, codes), (X.KeyRelease, reversed(codes))]:
            for code in seq:
                xtest.fake_input(display, event, code)
                display.sync()

    def text(value):
        shifted = {"@": "2", ":": "semicolon", "_": "minus"}
        normal = {"/": "slash", ".": "period", "-": "minus", " ": "space"}
        for char in value:
            if char in shifted or char.isupper():
                key("Shift_L", shifted.get(char, char.lower()))
            else:
                key(normal.get(char, char))

    from prior_settings import settings_click, settings_words

    label = "buildlab"
    origin.configure(x=0, y=0, width=930, height=610, stack_mode=X.Above)
    focus(origin)
    local("-C", local_client, "do", "-s", local_id, "client.sidebar.toggle")
    record = directory / "ssh-processes"

    def host_choice():
        return until(
            "saved host rendered in the picker choices",
            lambda: next(
                (
                    (x, y)
                    for word, x, y in settings_words(origin, display)
                    if word == label and 235 < x < 695 and 82 < y < 235
                ),
                None,
            ),
        )

    def select(action):
        before_clients = clients(remote)
        before_sessions = sessions(remote)
        focus(origin)
        local("-C", local_client, "do", "-s", local_id, action)
        if action == "client.host.add":
            text(address)
            key("Return")
            until(
                "host name picker after address lookup",
                lambda: any(
                    word == "rename" and 500 < x < 700 and 80 < y < 150
                    for word, x, y in settings_words(origin, display)
                ),
            )
            key("Control_L", "a")
        text(label)
        if action == "client.host.connect":
            settings_click(display, *host_choice())

        def attached():
            if clients(remote) - before_clients or sessions(remote) - before_sessions:
                return True
            if display.get_input_focus().focus == origin:
                key("Return")
            time.sleep(0.1)
            return False

        until("remote app or session registered after " + action, attached)
        assert clients(local) == {local_client}
        assert set(windows()) == {origin.id}, "opening the host created another window"
        return origin

    def point_for(name):
        return next(
            (
                (x, y)
                for word, x, y in settings_words(origin, display)
                if word == name and x < 173
            ),
            None,
        )

    def go_local():
        focus(origin)
        settings_click(
            display,
            *until(
                "local session in the current sidebar",
                lambda: point_for("localfixture"),
            ),
        )
        until(
            "local client active in this window",
            lambda: can_perform(local, local_client, local_id),
        )

    def go_remote():
        focus(origin)
        settings_click(
            display,
            *until("remote session beside local", lambda: point_for("remote")),
        )
        until(
            "remote host selected using the sidebar",
            lambda: not can_perform(local, local_client, local_id),
        )

    def dismiss(window):
        window.send_event(
            ClientMessage(
                window=window,
                client_type=display.intern_atom("WM_PROTOCOLS"),
                data=(
                    32,
                    [display.intern_atom("WM_DELETE_WINDOW"), X.CurrentTime, 0, 0, 0],
                ),
            )
        )
        display.sync()

    def can_perform(run, client, session):
        try:
            run("-C", client, "do", "-s", session, "session.refresh")
        except subprocess.CalledProcessError:
            return False
        return True

    select("client.host.add")
    catalog = [r["host"] for r in json.loads(local("hosts", "--json"))["hosts"]]
    assert any(
        h["label"] == label and address in h["endpoints"] for h in catalog
    ), catalog
    assert sessions(remote) == initial_remote
    print("PASS action client.host.add", flush=True)
    go_local()
    focus(origin)
    settings_click(display, 90, 21)
    until(
        "toolbar session menu opens",
        lambda: any(
            word == "find" and 100 < x < 175 and 55 < y < 90
            for word, x, y in settings_words(origin, display)
        ),
    )
    settings_click(display, 381, 186)
    until(
        "host menu creates a session on SSH", lambda: sessions(remote) - initial_remote
    )
    assert sessions(local) == {local_id}
    print("PASS toolbar session menu creates a session on its host", flush=True)
    initial_remote = sessions(remote)
    before_clients = clients(remote)
    before_masters = record.read_text().splitlines()
    go_local()
    local(
        "-C",
        local_client,
        "do",
        "-s",
        local_id,
        "client.host.switch",
        "--args",
        json.dumps({"host": label}),
    )
    until(
        "existing SSH connection selected",
        lambda: not can_perform(local, local_client, local_id),
    )
    assert set(windows()) == {origin.id} and clients(remote) == before_clients
    assert (
        sessions(remote) == initial_remote
        and record.read_text().splitlines() == before_masters
    )
    print("PASS action client.host.switch", flush=True)
    go_local()
    created_window = select("session.new.on_host")
    new = sessions(remote) - initial_remote
    assert len(new) == 1 and sessions(local) == {local_id}, (new, sessions(local))
    created = next(iter(new))
    remote(
        "api",
        "call",
        "-s",
        created,
        "session.set_label",
        json.dumps({"label": "remote"}),
    )
    assert record.read_text().splitlines() == before_masters
    state = json.loads(remote("api", "call", "-s", created, "session.view"))
    prior = next(
        tab["focused_block_id"]
        for tab in state["windows"]
        if tab["window_id"] == state["active_window_id"]
    )

    def pane_size():
        return json.loads(
            remote(
                "api",
                "call",
                "-s",
                created,
                "com.superlogical.terminal.size",
                json.dumps({"block_id": prior, "args": {}}),
            )
        )

    until(
        "desktop owns the new remote terminal",
        lambda: pane_size().get("owner") in clients(remote),
    )
    focus(created_window)
    text("echo rxpickershell")
    key("Return")
    capture = ("capture", "-s", created, "-b", prior, "--unwrap", "--trim")
    until(
        "keyboard input reached the newly created remote shell",
        lambda: "rxpickershell" in remote(*capture).splitlines(),
    )
    assert "rxpickershell" not in local("capture", "-s", local_id, "--unwrap", "--trim")
    print("PASS action session.new.on_host", flush=True)
    if check_activity:
        key("Control_L", "Alt_L", "7")
        until(
            "remote action output returned to the originating SSH shell",
            lambda: "first-file" in remote(*capture),
        )
        remote("send-key", "-s", created, "-b", prior, "ctrl+c")
        print(
            "PASS SSH output-file action returned its result using the attached host",
            flush=True,
        )

        def terminal_size():
            value = pane_size()
            return value["columns"], value["rows"]

        warm_size = terminal_size()
        go_local()
        for _ in range(3):
            local("-C", local_client, "do", "-s", local_id, "client.font.increase")
        go_remote()
        try:
            until(
                "font size change reached the warm SSH pane",
                lambda: terminal_size() < warm_size,
            )
        except AssertionError as error:
            raise AssertionError(
                f"Warm pane dimensions: {warm_size} before, {terminal_size()} after"
            ) from error
        go_local()
        local("-C", local_client, "do", "-s", local_id, "client.font.reset")
        go_remote()
        until(
            "font reset reached the warm SSH pane", lambda: terminal_size() == warm_size
        )
        print("PASS warm background panes share the workspace font size", flush=True)

        def view():
            state = json.loads(remote("api", "call", "-s", created, "session.view"))
            return next(
                w
                for w in state["windows"]
                if w["window_id"] == state["active_window_id"]
            )

        original = view()["focused_block_id"]
        result = json.loads(
            remote(
                "api",
                "call",
                "-s",
                created,
                "session.new_split",
                json.dumps(
                    {
                        "direction": "horizontal",
                        "side": "after",
                        "focus": False,
                        "layout": {
                            "block": {
                                "flavor": "com.superlogical.terminal.shell",
                                "options": {"shell": "none", "command": ["/bin/sh"]},
                            }
                        },
                    }
                ),
            )
        )
        blocked = result["block_ids"][0]
        assert blocked != original and view()["focused_block_id"] == original
        tab = view()
        assert tab["label"].startswith("Window ")
        remote(
            "send",
            "-s",
            created,
            "-b",
            original,
            "printf '\\033]2;Build Shell\\007\\033]7501;state=working:app=codex\\007'; sleep 30\n",
        )

        def report(message):
            encoded = base64.b64encode(message.encode()).decode()
            title = base64.b64encode(b"Approval").decode()
            other = base64.b64encode(b"Deploy pending").decode()
            status = "\\033]7501;state=blocked:app=opencode:kind=question"
            reports = (
                f"{status}:title={title}:msg={encoded}\\007"
                f"{status}:id=review:title={title}:msg={encoded}\\007"
                f"{status}:id=deploy:msg={other}\\007"
            )
            remote(
                "send",
                "-s",
                created,
                "-b",
                blocked,
                f"printf '\\033]2;Review Pane\\007{reports}'; "
                "while IFS= read -r status; do printf '%s' \"$status\"; done\n",
            )

        report("Needed")

        def records(block):
            status = json.loads(
                remote(
                    "api",
                    "call",
                    "-s",
                    created,
                    "com.superlogical.terminal.program_status",
                    json.dumps({"block_id": block, "args": {}}),
                )
            )
            return status["records"] or []

        until(
            "both matching reports and the separate task reached Rex",
            lambda: {record.get("id", "") for record in records(blocked)}
            == {"", "review", "deploy"},
        )
        until(
            "working report reached Rex",
            lambda: any(
                record.get("state") == "working" for record in records(original)
            ),
            error=lambda message: AssertionError(
                (message, remote("capture", "-s", created, "-b", original, "--trim"))
            ),
        )
        origin.configure(x=0, y=0, width=930, height=610, stack_mode=X.Above)
        focus(origin)
        go_local()
        local(
            "-C",
            local_client,
            "do",
            "-s",
            local_id,
            "client.sidebar.activity.by_priority",
        )

        def activity_words():
            # OCR only the sidebar. With the rest of the window included the
            # text in the much smaller Activity rows can be dropped as noise.
            image = ImageGrab.grab(
                (0, 41, 173, 365), xdisplay=display.get_display_name()
            )
            image = ImageOps.autocontrast(image.convert("L")).resize((692, 1296))
            png = io.BytesIO()
            image.save(png, format="PNG")
            words = subprocess.check_output(
                ["tesseract", "stdin", "stdout", "--psm", "6", "tsv"],
                input=png.getvalue(),
                stderr=subprocess.DEVNULL,
            ).decode()
            return [
                (
                    entry["text"].lower().strip(),
                    (int(entry["left"]) + int(entry["width"]) / 2) / 4,
                    41 + (int(entry["top"]) + int(entry["height"]) / 2) / 4,
                )
                for entry in csv.DictReader(io.StringIO(words), delimiter="\t")
                if entry["text"].strip()
            ]

        def waiting():
            words = activity_words()
            for index, (word, _, _) in enumerate(words[:-1]):
                if word == "waiting":
                    match = re.match(r"([0-9]+)s", words[index + 1][0])
                    if match:
                        return int(match[1]) + 1

        try:
            until(
                "wait duration ticks for a blocked pane on the SSH host",
                lambda: (waiting() or 0) > 2,
            )
        except AssertionError as failure:
            status = remote(
                "api",
                "call",
                "-s",
                created,
                "com.superlogical.terminal.program_status",
                json.dumps({"block_id": blocked, "args": {}}),
            )
            raise AssertionError(
                (
                    str(failure),
                    activity_words(),
                    status,
                    (directory / "picker-local-desktop.log").read_text(),
                )
            ) from failure
        until(
            "Activity retains the separate blocked task",
            lambda: {"deploy", "pending"} <= {word for word, _, _ in activity_words()},
        )
        until(
            "remote activity rendered in the local workspace",
            lambda: any(word == "approval" for word, _, _ in activity_words()),
        )
        words = activity_words()
        assert sum(word == "approval" for word, _, _ in words) == 1, words

        def pane_titles():
            return {"build", "shell", "review", "pane"} <= {
                word for word, _, _ in activity_words()
            }

        until(
            "Activity uses each reporting pane's title",
            pane_titles,
            error=lambda message: AssertionError((message, activity_words())),
        )
        remote(
            "api",
            "call",
            "-s",
            created,
            "session.focus_block",
            json.dumps({"block_id": blocked}),
        )
        until(
            "focus moved to the blocked pane",
            lambda: view()["focused_block_id"] == blocked,
        )
        # Give the view change time to repaint before checking both names again.
        time.sleep(0.3)
        assert pane_titles(), activity_words()
        remote(
            "api",
            "call",
            "-s",
            created,
            "session.focus_block",
            json.dumps({"block_id": original}),
        )
        until(
            "focus returned to the working pane",
            lambda: view()["focused_block_id"] == original,
        )
        remote(
            "api",
            "call",
            "-s",
            created,
            "session.set_window_label",
            json.dumps({"window_id": tab["window_id"], "label": "Ship Plan"}),
        )
        until(
            "Activity uses the renamed tab label",
            lambda: {"ship", "plan"} <= {word for word, _, _ in activity_words()},
        )
        point = until(
            "remote activity rendered in the local workspace",
            lambda: next(
                ((x, y) for word, x, y in activity_words() if word == "approval"), None
            ),
        )
        settings_click(display, *point)
        until(
            "cross-host Activity focused the reported block",
            lambda: view()["focused_block_id"] == blocked,
        )
        assert clients(local) == {local_client}
        print(
            "PASS local Activity shows an SSH pane and its elapsed wait, then jumps to it",
            flush=True,
        )

        before = until("oldest question has a wait timer", waiting)
        progress = base64.b64encode(b"BackgroundCompile").decode()
        remote(
            "send",
            "-s",
            created,
            "-b",
            blocked,
            f"\x1b]7501;state=working:app=opencode:msg={progress}\x07\n",
        )
        until(
            "the parent resumed working with the question outstanding",
            lambda: {
                (record.get("id", ""), record["state"]) for record in records(blocked)
            }
            == {("", "working"), ("review", "blocked"), ("deploy", "blocked")},
        )
        key("x")
        until(
            "the independent question remains after focus, typing and a working update",
            lambda: (
                {"approval", "needed"} <= {word for word, _, _ in activity_words()}
                and (waiting() or 0) >= before
            ),
        )
        words = [word for word, _, _ in activity_words()]
        assert words.count("approval") == 1 and "backgroundcompile" not in words, words

        def reset_to_local():
            remote(
                "api",
                "call",
                "-s",
                created,
                "session.focus_block",
                json.dumps({"block_id": original}),
            )
            until(
                "remote pane focus reset before jumping",
                lambda: view()["focused_block_id"] == original,
            )
            focus(origin)
            key("Super_L", "period")
            go_local()
            key("Super_L", "period")

        reset_to_local()
        local_pane = json.loads(local("api", "call", "-s", local_id, "session.view"))[
            "windows"
        ][0]["focused_block_id"]
        younger = base64.b64encode(b"New local question").decode()
        local(
            "send",
            "-s",
            local_id,
            "-b",
            local_pane,
            f"printf '\\033]7501;state=blocked:app=demo:kind=question:msg={younger}\\007'; sleep 30\n",
        )
        until(
            "the younger local question is visible",
            lambda: {"local", "question"} <= {word for word, _, _ in activity_words()},
        )
        key("Super_L", "Shift_L", "p")
        text("oldest blocked")
        until(
            "the jump command is discoverable in the palette",
            lambda: {"jump", "oldest", "blocked", "pane"}
            <= {word for word, _, _ in settings_words(origin, display)},
        )
        key("Return")
        until(
            "palette jumps past the younger local question to the oldest SSH pane",
            lambda: view()["focused_block_id"] == blocked,
        )

        reset_to_local()
        key("Alt_L", "Super_L", "j")
        until(
            "the default shortcut jumps to the same SSH pane",
            lambda: view()["focused_block_id"] == blocked,
        )

        reset_to_local()
        key("Control_L", "Alt_L", "j")
        until(
            "the custom shortcut jumps to the same SSH pane",
            lambda: view()["focused_block_id"] == blocked,
        )
        local("send-key", "-s", local_id, "-b", local_pane, "ctrl+c")
        local(
            "send",
            "-s",
            local_id,
            "-b",
            local_pane,
            "printf '\\033]7501;state=clear\\007\\033[2J\\033[H'\n",
        )
        remote(
            "send",
            "-s",
            created,
            "-b",
            blocked,
            "\x1b]7501;state=clear:id=review\x07\n",
        )
        until(
            "only the explicitly cleared question disappears",
            lambda: {"deploy", "pending"} <= {word for word, _, _ in activity_words()}
            and all(word != "approval" for word, _, _ in activity_words()),
        )
        print(
            "PASS palette and bindable shortcut jump to the oldest blocked pane across hosts",
            flush=True,
        )

        remote(
            "api",
            "call",
            "-s",
            created,
            "session.set_block_label",
            json.dumps({"block_id": blocked, "label": "navhostfixture"}),
        )
        remote(
            "api",
            "call",
            "-s",
            created,
            "session.focus_block",
            json.dumps({"block_id": original}),
        )
        until("remote focus reset", lambda: view()["focused_block_id"] == original)
        focus(origin)
        key("Super_L", "period")
        go_local()
        local_before = json.loads(local("api", "call", "-s", local_id, "session.view"))
        navigator_clients = clients(remote)
        local("-C", local_client, "do", "-s", local_id, "pane.go_to")
        text("navhostfixture " + label)
        from prior_settings import settings_words

        until(
            "remote search result reports its wait age",
            lambda: any(
                word == "waiting" and 210 < x < 730 and 135 < y < 310
                for word, x, y in settings_words(origin, display)
            ),
            error=lambda message: AssertionError(
                (message, settings_words(origin, display))
            ),
        )
        key("Return")
        until(
            "Go to Anything focused the exact SSH pane",
            lambda: view()["focused_block_id"] == blocked,
        )
        local_after = json.loads(local("api", "call", "-s", local_id, "session.view"))
        assert local_before["windows"] == local_after["windows"]
        assert clients(local) == {local_client} and clients(remote) == navigator_clients
        print("PASS action pane.go_to", flush=True)

        rgb = (229, 53, 143)
        pixels = base64.b64encode(bytes(rgb) * 16)
        picture = directory / "ssh-inline-image"
        picture.write_bytes(
            b"\x1b[2J\x1b[H\x1b_Ga=T,f=24,s=4,v=4,c=6,r=4,q=2;" + pixels + b"\x1b\\"
        )
        focus(created_window)
        remote("send", "-s", created, "-b", blocked, "\x03")
        remote(
            "send",
            "-s",
            created,
            "-b",
            blocked,
            "cat " + shlex.quote(str(picture)) + "\n",
        )

        def remote_image():
            screen = ImageGrab.grab(xdisplay=display.get_display_name()).convert("RGB")
            return any(
                color == rgb and count > 300
                for count, color in screen.getcolors(screen.width * screen.height)
            )

        until("inline image in the SSH terminal", remote_image)
        print("PASS real SSH terminal output rendered an inline image", flush=True)

        go_local()

        def host_positions():
            points = {
                word: y
                for word, x, y in settings_words(origin, display)
                if x < 173 and word in {"local", label}
            }
            return (points["local"], points[label]) if len(points) == 2 else None

        before = until("both host headings are visible", host_positions)
        settings_click(
            display,
            *until("the background host tab is visible", lambda: point_for("ship")),
        )
        until(
            "clicking the tab activated the remote host",
            lambda: not can_perform(local, local_client, local_id),
        )
        after = until("both host headings stay visible after switching", host_positions)
        assert (
            before[0] < before[1]
            and max(abs(a - b) for a, b in zip(before, after, strict=True)) < 3
        ), (before, after)
        print(
            "PASS clicking a remote tab leaves both host sections in place", flush=True
        )
        key("Alt_L", "Super_L", "bracketleft")
        until(
            "Navigate Back returned to local",
            lambda: can_perform(local, local_client, local_id),
        )
        key("Alt_L", "Super_L", "bracketright")
        until(
            "Navigate Forward returned to SSH",
            lambda: not can_perform(local, local_client, local_id),
        )

    if check_activity:
        go_local()
        before = set(windows())
        local(
            "-C",
            local_client,
            "do",
            "-s",
            local_id,
            "client.host.open_in_new_window",
            "--args",
            json.dumps({"host": label}),
        )
        separate = until(
            "explicit command opens an independent SSH window",
            lambda: next(
                (w for ident, w in windows().items() if ident not in before), None
            ),
        )
        assert record.read_text().splitlines() == before_masters
        dismiss(separate)
        until("separate host window closed", lambda: set(windows()) == {origin.id})
        assert record.read_text().splitlines() == before_masters
        go_local()
        local("-C", local_client, "do", "-s", local_id, "client.shortcuts.edit")

        text("new tab")
        key("Return")
        key("Return")
        key("Control_L", "F10")
        key("Return")
        shortcuts = directory / "rexorz" / "shortcuts.json"

        def recorded():
            bindings = json.loads(shortcuts.read_text())["bindings"]
            return {"action": "client.tab.new", "keys": ["ctrl+f10"]} in bindings

        try:
            until("recorded shortcut was saved", recorded)
        except AssertionError as error:
            raise AssertionError(
                (shortcuts.read_text(), settings_words(origin, display))
            ) from error

        def tabs(run, session):
            return len(
                json.loads(run("api", "call", "-s", session, "session.view"))["windows"]
            )

        def shortcut_pressed(run, session, previous):
            if tabs(run, session) > previous:
                return True
            key("Control_L", "F10")
            time.sleep(0.08)
            return tabs(run, session) > previous

        before_local = tabs(local, local_id)
        until(
            "recorded shortcut opens a local tab",
            lambda: shortcut_pressed(local, local_id, before_local),
        )
        settings_click(
            display,
            *until("remote session beside local", lambda: point_for("remote")),
        )
        until(
            "remote active after shortcut recording",
            lambda: not can_perform(local, local_client, local_id),
        )
        before_remote = tabs(remote, created)
        until(
            "the same recorded shortcut opens a remote tab",
            lambda: shortcut_pressed(remote, created, before_remote),
        )
        go_local()
        warm_setting = "client.setting.remote_hosts.background_panes.warm"
        for warm in (False, True):
            local(
                "-C",
                local_client,
                "do",
                "-s",
                local_id,
                warm_setting,
                "--args",
                json.dumps({"value": warm}),
            )
            settings_click(
                display,
                *until("remote session beside local", lambda: point_for("remote")),
            )
            until(
                "remote host selected using the sidebar",
                lambda: not can_perform(local, local_client, local_id),
            )
            go_local()
        local("-C", local_client, "do", "-s", local_id, "client.tab.new")

        def active_local_tab():
            state = json.loads(local("api", "call", "-s", local_id, "session.view"))
            return state["active_window_id"]

        local_tab = active_local_tab()
        tab_label = "Tearoff"
        local("window", "rename", "-s", local_id, local_tab, tab_label)

        def detach_local_tab():
            focus(origin)
            x, y = until(
                "the local tab is available for tear-off",
                lambda: next(
                    (
                        (x, y)
                        for word, x, y in settings_words(origin, display)
                        if word == tab_label.lower() and x > 180 and y < 75
                    ),
                    None,
                ),
            )
            xtest.fake_input(display, X.MotionNotify, x=int(x), y=int(y))
            xtest.fake_input(display, X.ButtonPress, 1)
            display.sync()
            xtest.fake_input(display, X.MotionNotify, x=int(x), y=int(y) + 60)
            xtest.fake_input(display, X.MotionNotify, x=875, y=150)
            display.sync()
            xtest.fake_input(display, X.ButtonRelease, 1)
            display.sync()
            return until(
                "tear-off opens a second local window",
                lambda: next(
                    (w for ident, w in windows().items() if ident != origin.id), None
                ),
            )

        torn = detach_local_tab()
        local(
            "-C",
            local_client,
            "do",
            "-s",
            local_id,
            "client.host.switch",
            "--args",
            json.dumps({"host": label}),
        )
        until(
            "SSH host selected while the detached window stays open",
            lambda: not can_perform(local, local_client, local_id),
        )
        dismiss(torn)
        until(
            "closed detached local window while the SSH host was active",
            lambda: set(windows()) == {origin.id},
        )
        go_local()
        torn = detach_local_tab()
        dismiss(torn)
        until(
            "reattached tab can be detached and closed again",
            lambda: set(windows()) == {origin.id},
        )
        print("PASS closing a detached tab returns it to its origin host", flush=True)
        from ssh_forward import assert_ssh_closed

        heading = until("attached remote host heading", lambda: point_for(label))
        settings_click(display, *heading, button=3)
        until(
            "host context menu offers window and disconnect actions",
            lambda: {"disconnect", "window"}
            <= {
                word
                for word, x, y in settings_words(origin, display)
                if heading[0] < x < heading[0] + 180
                and heading[1] - 95 < y < heading[1] + 100
            },
        )
        key("Up")
        key("Return")

        def disconnected():
            try:
                assert_ssh_closed(record)
            except AssertionError:
                return False
            return True

        until("disconnect reaps the private SSH master", disconnected)
        assert clients(local) == {local_client} and set(windows()) == {origin.id}
        assert not list(Path(directory).glob("rexorz-action-*"))
        print(
            "PASS warm host switching and right-click Disconnect reap the private SSH master",
            flush=True,
        )
        select("client.host.connect")
        print("PASS action client.host.connect", flush=True)
        go_local()
        local(
            "-C",
            local_client,
            "do",
            "-s",
            local_id,
            "client.host.disconnect",
        )
        settings_click(display, *host_choice())
        until("Disconnect Host action reaps the SSH master", disconnected)
        print("PASS action client.host.disconnect", flush=True)
        before_solo = clients(remote)
        solo = start(
            "solo-remote-desktop", binary, "--ssh", address, "--session", created
        )

        def solo_window():
            for candidate in display.screen().root.query_tree().children:
                try:
                    prop = candidate.get_full_property(pid, X.AnyPropertyType)
                    if (
                        prop
                        and prop.value[0] == solo.pid
                        and candidate.get_attributes().map_state == X.IsViewable
                    ):
                        return candidate
                except BadWindow:
                    continue

        single = until("standalone SSH workspace", solo_window)
        until("standalone SSH client attached", lambda: clients(remote) - before_solo)
        single.configure(x=0, y=0, width=930, height=610)
        focus(single)
        settings_click(display, 50, 22)
        until(
            "standalone command palette opened",
            lambda: any(
                word.rstrip(".…") == "commands" and x > 220 and y < 95
                for word, x, y in settings_words(single, display)
            ),
        )
        text("disconnect host")
        command = until(
            "standalone Disconnect Host command",
            lambda: next(
                (
                    (x, y)
                    for word, x, y in settings_words(single, display)
                    if word == "disconnect" and x > 220 and 100 < y < 170
                ),
                None,
            ),
        )
        settings_click(display, *command)
        until(
            "choose the sole remote host",
            lambda: any(
                word == "disconnect" and x > 220 and y < 95
                for word, x, y in settings_words(single, display)
            ),
        )
        key("Return")
        until("standalone Disconnect Host released its SSH master", disconnected)
        assert created in sessions(remote)
        print("PASS standalone disconnect preserves the remote session", flush=True)
        dismiss(single)
        until("standalone workspace closed", lambda: solo_window() is None)
        focus(origin)
        local(
            "-C",
            local_client,
            "do",
            "-s",
            local_id,
            "client.host.switch",
            "--args",
            '{"local":true,"read_only":true}',
        )
        until(
            "local host switch completed and replied", lambda: len(clients(local)) == 2
        )
        assert set(windows()) == {origin.id}
        print("PASS external local host switch returns its reply", flush=True)
