"""Exercise shortcut and session layout controls through Rexorz's accessibility tree."""

import json
from pathlib import Path
import time

from Xlib import X, XK
from Xlib.ext import xtest


def type_keys(keyboard, *names):
    codes = [keyboard.keysym_to_keycode(XK.string_to_keysym(name)) for name in names]
    assert all(codes), names
    for event, sequence in ((X.KeyPress, codes), (X.KeyRelease, reversed(codes))):
        for code in sequence:
            xtest.fake_input(keyboard, event, code)
            keyboard.sync()


def check_shortcuts(find, click, keyboard, settings_window, until):
    click("Shortcuts")
    settings_window.set_input_focus(X.RevertToParent, X.CurrentTime)
    settings_window.display.flush()
    click("Search shortcuts")
    time.sleep(0.1)
    for character in "split pane right":
        type_keys(keyboard, "space" if character == " " else character)

    until(
        "shortcut search filters out unrelated commands",
        lambda: find(lambda item: item.name == "Rebind New Tab (Super+T)") is None,
    )
    try:
        click("Rebind Split Pane Right (Super+D)")
    except AssertionError:
        visible = []

        def related(item):
            if "split" in (item.name or "").lower():
                visible.append(item.name)
            return False

        find(related)
        print("Matching shortcut controls:", visible, flush=True)
        raise
    until(
        "shortcut recorder opened",
        lambda: find(lambda item: item.name == "Record Shortcut for Split Pane Right"),
    )
    settings_window.set_input_focus(X.RevertToParent, X.CurrentTime)
    settings_window.display.flush()
    type_keys(keyboard, "Super_L", "t")
    until(
        "live warning names the displaced shortcut",
        lambda: find(
            lambda item: (item.name or "").startswith("Already bound to New Tab")
        ),
    )
    type_keys(keyboard, "Return")
    file = Path.home() / "rexorz/shortcuts.json"

    def layer():
        return json.loads(file.read_text()) if file.exists() else {}

    until(
        "the recorder saved the new key",
        lambda: layer().get("bindings")
        == [{"keys": ["cmd+t"], "action": "pane.split.right"}],
    )
    assert any(
        entry == {"keys": ["cmd+t"], "action": "client.tab.new"}
        for entry in layer()["removals"]
    )
    click("Unbind Split Pane Right (Super+T)")
    until(
        "unbind removes the recorded chord from Settings",
        lambda: layer()["bindings"] == []
        and find(lambda item: item.name == "Rebind Split Pane Right (Super+T)") is None,
    )
    click("Reset Split Pane Right")
    until(
        "row reset restores both split keys",
        lambda: find(lambda item: item.name == "Rebind Split Pane Right (Super+D)"),
    )
    click("Reset All")
    until(
        "reset-all clears bindings and removals",
        lambda: layer() == {"bindings": [], "removals": []},
    )
    check_copy_mode_shortcuts(find, click, keyboard, settings_window, until, layer)
    print(
        "PASS Shortcuts search, live conflict, record, unbind, row reset and Reset All"
    )


def check_copy_mode_shortcuts(find, click, keyboard, settings_window, until, layer):
    from pyatspi import STATE_FOCUSED

    click("Search shortcuts")
    until(
        "shortcut search takes focus",
        lambda: find(
            lambda item: item.name == "Search shortcuts"
            and item.getState().contains(STATE_FOCUSED)
        ),
    )
    type_keys(keyboard, "Control_L", "a")
    for character in "copy mode cursor motion left":
        type_keys(keyboard, "space" if character == " " else character)

    letter = "Move Copy Mode Cursor · H"
    arrow = "Move Copy Mode Cursor · Left"
    until(
        "copy mode search narrows to left-motion aliases",
        lambda: find(lambda item: item.name == f"Rebind {letter} (H)")
        and find(lambda item: item.name == f"Rebind {arrow} (Left)")
        and find(lambda item: item.name == "Rebind Move Copy Mode Cursor · L (L)")
        is None,
    )
    click(f"Rebind {letter} (H)")
    until(
        "copy mode recorder opened",
        lambda: find(lambda item: item.name == f"Record Shortcut for {letter}"),
    )
    settings_window.set_input_focus(X.RevertToParent, X.CurrentTime)
    settings_window.display.flush()
    type_keys(keyboard, "a")
    type_keys(keyboard, "Return")
    type_keys(keyboard, "BackSpace")
    until(
        "copy mode recorder captured a chord",
        lambda: find(lambda item: item.name == "Remove Last Key"),
    )
    click("Save")
    until(
        "copy mode preserves the action arguments and original chord",
        lambda: layer().get("copy_mode")
        == [
            {
                "original": {
                    "action": "pane.copy_mode.move",
                    "args": {"motion": "left"},
                    "keys": ["h"],
                },
                "keys": ["a", "enter", "backspace"],
            }
        ],
    )
    assert layer()["bindings"] == [] and layer()["removals"] == []
    click(f"Unbind {arrow} (Left)")
    until(
        "copy mode rows keep separate edits for alternative keys",
        lambda: len(layer().get("copy_mode", [])) == 2,
    )
    click(f"Reset {letter}")
    until(
        "resetting the letter leaves the arrow unbound",
        lambda: [row["original"]["keys"] for row in layer().get("copy_mode", [])]
        == [["left"]]
        and find(lambda item: item.name == f"Rebind {letter} (H)"),
    )
    click("Reset All")
    until(
        "reset-all clears the copy mode overrides",
        lambda: layer() == {"bindings": [], "removals": []}
        and find(lambda item: item.name == f"Rebind {arrow} (Left)"),
    )


def check_layouts(rex, action, session, click, until, find, keyboard):
    def session_view(sid):
        return json.loads(rex("api", "call", "-s", sid, "session.view"))

    active, notes = session_view(session)["windows"]
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.set_window_label",
        json.dumps({"window_id": active["window_id"], "label": "Editor"}),
    )
    rex("split", "-s", session, "--split=right", "--shell=none", "--", "/bin/sh")
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.new_layer",
        json.dumps(
            {
                "window_id": active["window_id"],
                "bounds": [0.2, 0.2, 0.4, 0.5],
                "layout": {
                    "block": {
                        "flavor": "com.superlogical.terminal.shell",
                        "label": "Logs",
                    }
                },
            }
        ),
    )
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.set_window_label",
        json.dumps({"window_id": notes["window_id"], "label": "Notes"}),
    )
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.focus_window",
        json.dumps({"window_id": active["window_id"]}),
    )

    def current_catalog():
        file = Path.home() / "rexorz/layouts.json"
        return json.loads(file.read_text()) if file.exists() else {}

    action("session.refresh")
    action("session.layout.save_current", name="Workbench")
    catalog = until("saved current session", lambda: current_catalog().get("templates"))
    template = catalog[0]
    assert [tab["label"] for tab in template["tabs"]] == ["Editor", "Notes"]
    assert template["tabs"][0]["root"]["type"] == "split"
    assert template["tabs"][0]["floats"][0]["bounds"] == [0.2, 0.2, 0.4, 0.5]
    layout_id = template["id"]
    click("Layouts")
    click("Default New-Session Layout")
    click("Workbench")
    until(
        "global layout ID recorded",
        lambda: current_catalog().get("default_session_layout") == layout_id,
    )
    click("New Layout")
    click("Save")
    local_layout = until(
        "the structured layout form saved a new template",
        lambda: next(
            (
                layout
                for layout in current_catalog()["templates"]
                if layout["name"] == "New layout"
            ),
            None,
        ),
    )
    click("Local")
    click("New layout")
    until(
        "per-host layout ID recorded",
        lambda: current_catalog().get("host_defaults") == {"local": local_layout["id"]},
    )
    check_editor(click, until, current_catalog, find, keyboard)

    def sessions():
        return set(rex("session", "ls", "--quiet", "--short=false").splitlines())

    def spawn(call):
        prior = sessions()
        call()
        return until(
            "new template session", lambda: next(iter(sessions() - prior), None)
        )

    local = spawn(lambda: action("session.new"))
    assert len(session_view(local)["windows"]) == 1
    action("session.select", session_id=session, target=local)
    click("Local")
    click("Use Global Default")
    until("host override removed", lambda: not current_catalog().get("host_defaults"))

    lua = Path.home() / "init.lua"
    lua.write_text(
        'rex.action{ name="layoutfixture", title="Layout fixture", run=function() '
        f'rex.client.queue("session.new.with_layout", {{layout="{layout_id}"}}) end }}\n'
    )
    rex("config", "reload")
    calls = (
        lambda: action("session.new"),
        lambda: action("session.new.with_layout", layout=layout_id),
        lambda: rex("do", "-s", session, "layoutfixture"),
    )
    for call in calls:
        sid = spawn(call)
        view = session_view(sid)
        first, second = view["windows"]
        tiled, floating = first["layers"]
        assert (first["label"], second["label"]) == ("Editor", "Notes")
        assert first["window_id"] == view["active_window_id"]
        assert tiled["layout"]["split"]["direction"] == "horizontal"
        assert (
            abs(
                tiled["layout"]["split"]["ratio"] - template["tabs"][0]["root"]["ratio"]
            )
            < 0.001
        )
        assert all(
            abs(got - expected) < 1e-6
            for got, expected in zip(
                floating["bounds"], [0.2, 0.2, 0.4, 0.5], strict=True
            )
        ), floating["bounds"]
        assert floating["blocks"][0]["label"] == "Logs"
        action("session.select", session_id=session, target=sid)
    print(
        "PASS Layouts captures a split and float, assigns defaults and recreates the session"
    )


def check_editor(click, until, current_catalog, find, keyboard):
    originals = {layout["id"] for layout in current_catalog()["templates"]}
    click("New Layout")
    click("Back")
    click("New Layout")
    click("Split right")
    click("Increase split ratio")
    click("Add floating pane")
    click("Increase float left")
    click("Start minimized")
    click("Add tab")
    click("Set startup tab")
    click("Move tab earlier")
    click("JSON")
    until("multiline source is open", lambda: find(lambda n: n.name == "Layout JSON"))
    type_keys(keyboard, "Control_L", "End")
    type_keys(keyboard, "Return")
    type_keys(keyboard, "x")
    until(
        "malformed JSON disables Save", lambda: find(lambda n: n.name == "Save") is None
    )
    type_keys(keyboard, "BackSpace")
    click("Layout")
    click("Save")
    saved = until(
        "the diagram saved its edited template",
        lambda: next(
            (
                layout
                for layout in current_catalog()["templates"]
                if layout["id"] not in originals
            ),
            None,
        ),
    )
    blank, split = saved["tabs"]
    assert saved["active_tab"] == 0
    assert blank["root"]["type"] == "pane"
    assert split["root"]["direction"] == "horizontal"
    assert abs(split["root"]["ratio"] - 0.55) < 0.001
    floating = split["floats"][0]
    assert abs(floating["bounds"][0] - 0.19) < 0.001
    assert floating["minimized"]
    print("PASS Layout editor navigation, diagram edits, startup order and JSON view")


def check_custom_action_editor(click, keyboard, settings_window, until, find):
    from shutil import which
    import subprocess

    if not which("xclip"):
        return
    import pyatspi

    click("Custom Actions")
    click("New Command")
    for label in (
        "Title",
        "Command Arguments",
        "Output Template",
        "Floating Bounds",
        "Trim Trailing Newline",
    ):
        until(
            f"action editor exposes {label}",
            lambda label=label: find(lambda item: item.name == label),
        )

    def choose(label):
        item = until(
            f"the anchored dropdown exposes {label}",
            lambda: find(
                lambda item: item.name == label
                and item.getRole() == pyatspi.ROLE_RADIO_BUTTON
            ),
        )
        assert item.queryAction().doAction(0)

    click("Placement")
    choose("Split side by side")
    click("Split Side")
    choose("Before current pane")
    until(
        "the choice updates the inline value and keeps the editor open",
        lambda: find(
            lambda item: item.name == "Split Side"
            and item.description == "Before current pane"
        ),
    )
    assert find(lambda item: item.name == "Split Ratio")
    assert find(lambda item: item.name == "Floating Bounds") is None
    toggle = until(
        "the output switch exposes its checked state",
        lambda: find(
            lambda item: item.name == "Trim Trailing Newline"
            and item.getRole() == pyatspi.ROLE_CHECK_BOX
        ),
    )
    enabled = toggle.getState().contains(pyatspi.STATE_CHECKED)
    assert toggle.queryAction().doAction(0)
    until(
        "the switch changes inline",
        lambda: toggle.getState().contains(pyatspi.STATE_CHECKED) != enabled,
    )
    assert find(lambda item: item.name == "Command Arguments")
    click("Edit as JSON or fields")
    until(
        "action editor exposes JSON",
        lambda: find(lambda item: item.name == "Action JSON"),
    )
    time.sleep(0.25)
    settings_window.set_input_focus(X.RevertToParent, X.CurrentTime)
    settings_window.display.flush()
    spec = {
        "id": "fixture-action",
        "title": "Fixture output",
        "shell": "none",
        "command": ["/bin/true"],
        "capture": "static_template",
        "template": "fixture draft",
    }
    subprocess.run(
        ["xclip", "-i", "-selection", "clipboard"],
        input=json.dumps(spec, indent=2),
        text=True,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=True,
        timeout=4,
    )
    type_keys(keyboard, "Control_L", "a")
    type_keys(keyboard, "Control_L", "v")
    time.sleep(0.1)
    click("Save Action")
    catalog = Path.home() / "rexorz/custom_actions.json"

    def saved():
        if catalog.exists():
            return next(
                (
                    action
                    for action in json.loads(catalog.read_text())["actions"]
                    if action["id"] == spec["id"]
                ),
                None,
            )

    action = until("custom action written from its JSON editor", saved)
    assert all(action[key] == value for key, value in spec.items())
    click("Shortcuts")
    settings_window.set_input_focus(X.RevertToParent, X.CurrentTime)
    settings_window.display.flush()
    click("Search shortcuts")
    time.sleep(0.15)
    type_keys(keyboard, "Control_L", "a")
    for character in "fixture output":
        type_keys(keyboard, "space" if character == " " else character)

    try:
        until(
            "custom action is separately searchable in Shortcuts",
            lambda: find(lambda item: item.name == "Assign Fixture output"),
        )
    except AssertionError as error:
        from prior_settings import settings_words

        if which("tesseract"):
            print("Settings:", settings_words(settings_window, keyboard), flush=True)
        raise error
    if which("tesseract"):
        from prior_settings import settings_words

        until(
            "the filtered action row is visibly rendered in Settings",
            lambda: {"fixture", "output"}
            <= {
                word
                for word, _, y in settings_words(settings_window, keyboard)
                if y > 180
            },
        )
    click("Assign Fixture output")
    until(
        "custom action opens the shared recorder",
        lambda: find(lambda item: item.name == "Record Shortcut for Fixture output"),
    )
    type_keys(keyboard, "Control_L", "F11")
    type_keys(keyboard, "Return")
    shortcut = Path.home() / "rexorz/shortcuts.json"
    binding = {
        "action": "client.custom_action.run",
        "keys": ["ctrl+f11"],
        "args": {"id": spec["id"]},
    }
    until(
        "custom action shortcut saved with its action ID",
        lambda: binding in json.loads(shortcut.read_text())["bindings"],
    )
    click("Custom Actions")
    click("Delete Fixture output")
    until(
        "the delete confirmation is an accessible Settings dialog",
        lambda: find(lambda item: item.name == "Delete Custom Action: Fixture output"),
    )
    type_keys(keyboard, "Escape")
    until(
        "Escape preserves the action",
        lambda: find(lambda item: item.name == "Delete Fixture output"),
    )
    assert saved() and binding in json.loads(shortcut.read_text())["bindings"]
    click("Delete Fixture output")
    until(
        "the confirmation dialog reopened before keyboard navigation",
        lambda: find(lambda item: item.name == "Delete Custom Action: Fixture output"),
    )
    type_keys(keyboard, "Tab")
    type_keys(keyboard, "Return")
    until(
        "deleting the action removes the catalog entry and its shortcut",
        lambda: not saved()
        and binding not in json.loads(shortcut.read_text())["bindings"],
    )
    print(
        "PASS custom action editor accessibility, Shortcuts search/rebind, and modal deletion"
    )
