"""Read and act on Rex through the private desktop's real AT-SPI bus."""

import ast
import json
import os
from pathlib import Path
import shutil
import subprocess


def check_accessibility(
    env,
    rex,
    workspace,
    launch,
    close_window,
    client_id,
    titled_window,
    dismiss_window,
    until,
    skip,
    milestone=False,
    program_resume=None,
):
    try:
        import pyatspi
    except ImportError:
        skip("install python3-pyatspi for the accessibility test")
    launcher = next(
        (
            candidate
            for candidate in (
                Path("/usr/libexec/at-spi-bus-launcher"),
                Path("/usr/lib/at-spi2-core/at-spi-bus-launcher"),
            )
            if candidate.is_file()
        ),
        None,
    )
    if launcher is None:
        skip("install the AT-SPI registry and bus launcher")
    registry = launcher.with_name("at-spi2-registryd")
    if not registry.is_file():
        skip("install the AT-SPI registry")

    bus = launch(
        [launcher, "--launch-immediately", "--a11y=1", "--screen-reader=1"],
        stdout=subprocess.DEVNULL,
    )

    def bus_ready():
        assert bus.poll() is None
        address = subprocess.run(
            [
                "gdbus",
                "call",
                "--session",
                "--dest",
                "org.a11y.Bus",
                "--object-path",
                "/org/a11y/bus",
                "--method",
                "org.a11y.Bus.GetAddress",
            ],
            capture_output=True,
            text=True,
            timeout=3,
        )
        return ast.literal_eval(address.stdout)[0] if address.returncode == 0 else None

    address = until("private accessibility bus", bus_ready)
    env["AT_SPI_BUS_ADDRESS"] = os.environ["AT_SPI_BUS_ADDRESS"] = address
    launch([registry], stdout=subprocess.DEVNULL)
    until(
        "private accessibility registry",
        lambda: "(true,)"
        in subprocess.check_output(
            [
                "gdbus",
                "call",
                "--address",
                address,
                "--dest",
                "org.freedesktop.DBus",
                "--object-path",
                "/org/freedesktop/DBus",
                "--method",
                "org.freedesktop.DBus.NameHasOwner",
                "org.a11y.atspi.Registry",
            ],
            text=True,
            timeout=3,
        ),
    )

    def find(predicate):
        def search(accessible):
            if accessible is None:
                return None
            try:
                if predicate(accessible):
                    return accessible
                for child in accessible:
                    if result := search(child):
                        return result
            except (LookupError, RuntimeError, TypeError):
                return None

        return search(pyatspi.Registry.getDesktop(0))

    if program_resume is not None:
        return program_resume(find)

    if not milestone:
        home = Path(env["REX_RUNTIME_DIR"])
        assert home == Path(env["HOME"]) == Path(env["XDG_CONFIG_HOME"])
        (home / ".codex").mkdir()

    if shutil.which("zenity"):
        positive = launch(["zenity", "--info", "--text=Private accessibility control"])
        until(
            "GTK positive control on the accessibility bus",
            lambda: find(lambda item: item.name == "zenity"),
        )
        positive.terminate()

    session = json.loads(rex("new", "--json", "--", "/bin/sh"))["session_id"]
    process, window = workspace("--session", session)
    client = until("workspace client registration", lambda: client_id(process.pid))

    def view():
        state = json.loads(rex("api", "call", "-s", session, "session.view"))
        return next(
            tab
            for tab in state["windows"]
            if tab["window_id"] == state["active_window_id"]
        )

    def label(pane, name):
        rex(
            "api",
            "call",
            "-s",
            session,
            "session.set_block_label",
            json.dumps({"block_id": pane, "label": name}),
        )

    work = view()["focused_block_id"]
    label(work, "Accessibility terminal")
    rex("split", "-s", session, "--", "/bin/sh")
    other = view()["focused_block_id"]
    assert other != work
    label(other, "Second pane")

    def terminal():
        return find(
            lambda item: item.name == "Accessibility terminal"
            and item.getRole() == pyatspi.ROLE_TERMINAL
        )

    pane = until("workspace terminal on the AT-SPI bus", terminal)
    marker = "a11y café 界"
    rex("send", "-s", session, "-b", work, f"printf '{marker}\\n'\n")

    def read_text():
        item = terminal()
        if item:
            try:
                return item.queryText().getText(0, -1)
            except NotImplementedError:
                return ""
        return ""

    try:
        until(
            "live Unicode output available through AT-SPI Text",
            lambda: marker in read_text().splitlines(),
        )
    except AssertionError:
        print(
            "Terminal capture:",
            repr(rex("capture", "-s", session, "-b", work, "--trim")),
        )
        print("AT-SPI Text:", repr(read_text()), terminal().get_interfaces())
        raise
    assert pane.queryText().caretOffset >= 0
    assert pane.queryComponent().grabFocus()
    until(
        "AT-SPI focus selected the exact server pane",
        lambda: view()["focused_block_id"] == work,
    )
    first_tab = view()["window_id"]
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.set_window_label",
        json.dumps({"window_id": first_tab, "label": "Accessible first tab"}),
    )
    rex("-C", client, "do", "-s", session, "client.tab.new")
    until("second tab opened", lambda: view()["window_id"] != first_tab)
    first = until(
        "first tab is exposed to AT-SPI",
        lambda: find(
            lambda item: item.name == "Accessible first tab"
            and item.getRole() == pyatspi.ROLE_PAGE_TAB
        ),
    )
    assert first.queryAction().doAction(0)
    until("AT-SPI activated the exact tab", lambda: view()["window_id"] == first_tab)
    print("PASS AT-SPI reads terminal text and caret, and changes pane and tab focus")

    rex("-C", client, "do", "-s", session, "client.settings")
    settings = until(
        "Settings window registered with AT-SPI",
        lambda: find(
            lambda item: item.name == "Rexorz Settings"
            and item.getRole() == pyatspi.ROLE_FRAME
        ),
    )

    def click(label):
        control = until(
            f"accessible {label}",
            lambda: find(
                lambda item: item.name == label
                and item.getRole() in (pyatspi.ROLE_PUSH_BUTTON, pyatspi.ROLE_ENTRY)
            ),
        )
        assert control.queryAction().doAction(0)

    if not milestone:
        check_integrations(home, rex, find, click, until)

    interface = next(child for child in settings if child.name == "Interface")
    assert interface.queryAction().doAction(0)
    below = until(
        "inline toolbar layout available",
        lambda: find(
            lambda item: item.name == "Below"
            and item.getRole() == pyatspi.ROLE_RADIO_BUTTON
        ),
    )
    assert not below.getState().contains(pyatspi.STATE_CHECKED)
    assert below.queryAction().doAction(0)
    until(
        "inline toolbar layout selection is announced",
        lambda: below.getState().contains(pyatspi.STATE_CHECKED),
    )
    developer = next(child for child in settings if child.name == "Developer")
    assert developer.queryAction().doAction(0)
    toggle = until(
        "Developer Mode checkbox available",
        lambda: find(
            lambda item: item.name.lower() == "developer mode"
            and item.getRole() == pyatspi.ROLE_CHECK_BOX
        ),
    )
    assert not toggle.getState().contains(pyatspi.STATE_CHECKED)
    assert toggle.queryAction().doAction(0)
    until(
        "AT-SPI toggle updates the native setting",
        lambda: toggle.getState().contains(pyatspi.STATE_CHECKED),
    )
    edit = until(
        "Terminal Anchoring setting available",
        lambda: find(lambda item: item.name == "Terminal Anchoring"),
    )
    assert edit.queryAction().doAction(0)
    bottom = until(
        "pop-up exposes its choices",
        lambda: find(
            lambda item: item.name == "Bottom"
            and item.getRole() == pyatspi.ROLE_RADIO_BUTTON
        ),
    )
    assert bottom.queryAction().doAction(0)
    until(
        "dropdown choice saved and returned to Settings",
        lambda: find(
            lambda item: item.name == "Terminal Anchoring"
            and "Bottom" in (item.description or "")
        ),
    )
    print("PASS AT-SPI selects a Settings dropdown choice")
    terminal_settings = next(child for child in settings if child.name == "Terminal")
    assert terminal_settings.queryAction().doAction(0)
    for label in ("Cursor Style", "Blink Speed"):
        until(
            f"AT-SPI can find {label} in Terminal Settings",
            lambda label=label: find(
                lambda item: item.name == label
                and item.getRole() == pyatspi.ROLE_PUSH_BUTTON
            ),
        )
    from Xlib import X, XK, display as x11
    from Xlib.ext import xtest

    def button(label):
        return find(
            lambda item: item.name == label
            and item.getRole() == pyatspi.ROLE_PUSH_BUTTON
        )

    settings_window = titled_window("Rexorz Settings")
    settings_window.set_input_focus(X.RevertToParent, X.CurrentTime)
    settings_window.display.flush()
    search = until(
        "accessible Search Settings button", lambda: button("Search Settings")
    )
    assert search.queryAction().doAction(0)
    until(
        "accessible settings search field",
        lambda: find(
            lambda item: item.name == "Search Settings"
            and item.getRole() == pyatspi.ROLE_ENTRY
        ),
    )
    keyboard = x11.Display()
    try:
        for letter in "toolbar":
            code = keyboard.keysym_to_keycode(XK.string_to_keysym(letter))
            xtest.fake_input(keyboard, X.KeyPress, code)
            xtest.fake_input(keyboard, X.KeyRelease, code)
        keyboard.sync()
    finally:
        keyboard.close()
    clear = until(
        "accessible search clear button", lambda: button("Clear Settings Search")
    )
    assert button("Developer") is None
    assert clear.queryAction().doAction(0)
    until("clearing search restores the category actions", lambda: button("Developer"))
    assert button("Clear Settings Search") is None

    click("Shortcuts")
    until("keybind preset on the Shortcuts page", lambda: button("Keybind Preset"))
    if milestone:
        from milestone_settings import (
            check_custom_action_editor,
            check_layouts,
            check_shortcuts,
        )

        def action(command, target=session, **args):
            return rex(
                "-C", client, "do", "-s", target, command, "--args", json.dumps(args)
            )

        keyboard = x11.Display()
        try:
            check_shortcuts(find, click, keyboard, settings_window, until)
            check_layouts(rex, action, session, click, until, find, keyboard)
            check_custom_action_editor(click, keyboard, settings_window, until, find)
        finally:
            keyboard.close()

    click("Plugins & Bars")
    click("Plugin Inspector")
    until(
        "Inspector exposes its empty state through AT-SPI",
        lambda: find(lambda item: item.name == "No visual plugins installed"),
    )
    until("Inspector exposes Install Plugin", lambda: button("Install Plugin…"))
    click("Back")
    until("Back returns to Plugins & Bars", lambda: button("Plugin Inspector"))

    click("Notifications")
    volume = until(
        "Activity Sound Volume is a slider",
        lambda: find(
            lambda item: item.name == "Activity Sound Volume"
            and item.getRole() == pyatspi.ROLE_SLIDER
        ),
    ).queryValue()
    assert (volume.minimumValue, volume.maximumValue) == (0, 100)
    volume.currentValue = 35
    until(
        "the volume slider accepts AT-SPI value changes",
        lambda: volume.currentValue == 35,
    )

    dismiss_window(settings_window)
    close_window(process, window)
    print("PASS AT-SPI navigates Rexorz Settings and toggles a real option")


def check_integrations(home, rex, find, click, until):
    import pyatspi

    def codex_status():
        report = json.loads(rex("skill", "status", "--json"))
        return next(agent for agent in report["harnesses"] if agent["id"] == "codex")

    initial = codex_status()
    assert initial["detected"]
    assert all(Path(item["path"]).is_relative_to(home) for item in initial["items"])
    hook = home / ".codex/hooks.json"
    skill = home / ".agents/skills/rex/SKILL.md"
    click("Integrations")
    click("Install Codex")
    until(
        "Codex installation", lambda: find(lambda item: item.name == "Codex — Current")
    )
    assert hook.is_file() and skill.is_file()
    assert codex_status()["session_naming"] is False

    hook.unlink()
    click("Refresh Integrations")
    until(
        "missing Codex hook",
        lambda: find(lambda item: item.name == "Codex — Incomplete"),
    )
    click("Update Codex")
    until("Codex repair", lambda: find(lambda item: item.name == "Codex — Current"))
    assert hook.is_file()

    naming = until(
        "Codex session naming checkbox",
        lambda: find(
            lambda item: (item.name or "").startswith(
                "Automatic Session Naming for Codex"
            )
            and item.getRole() == pyatspi.ROLE_CHECK_BOX
        ),
    )
    assert not naming.getState().contains(pyatspi.STATE_CHECKED)
    assert naming.queryAction().doAction(0)
    until("Codex session naming enabled", lambda: codex_status().get("session_naming"))
    click("Remove Codex")
    until(
        "Codex removal", lambda: find(lambda item: item.name == "Codex — Not installed")
    )
    assert all(item["state"] == "missing" for item in codex_status()["items"])
    print("PASS AT-SPI installs, repairs, configures and removes the Codex integration")
