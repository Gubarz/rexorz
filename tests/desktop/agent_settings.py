"""Exercise advertised settings actions through Rex without UI automation."""

import copy
from contextlib import closing
import json
import shutil
import subprocess

from Xlib.display import Display

from harness import until
from workspace import read_clipboard

REQUIRED_ACTIONS = {
    "client.skills.status",
    "client.skills.setup",
    "client.skills.remove",
    "client.settings.get",
    "client.settings.set",
    "client.layout.list",
    "client.layout.get",
    "client.layout.create",
    "client.layout.update",
    "client.layout.delete",
    "client.layout.assign",
    "client.custom_action.list",
    "client.custom_action.get",
    "client.custom_action.create",
    "client.custom_action.update",
    "client.custom_action.delete",
    "client.shortcuts.get",
    "client.shortcuts.set",
    "client.shortcuts.remove",
    "client.shortcuts.reset",
    "client.plugins.list",
    "client.plugins.configure",
    "client.plugins.enable",
    "client.plugins.install",
    "client.bars.get",
    "client.bars.set",
}


def rejected(call, action_name, **args):
    try:
        call(action_name, **args)
    except subprocess.CalledProcessError as error:
        assert error.output.strip(), (action_name, error)
    else:
        raise AssertionError(f"Invalid {action_name} request succeeded")


def check_agent_settings(directory, perform, advertised):
    def call(action_name, **args):
        try:
            reply = json.loads(perform(action_name, **args))
        except subprocess.CalledProcessError as error:
            print(error.output, flush=True)
            raise
        assert isinstance(reply, dict), (action_name, reply)
        return reply

    catalog = {entry["name"]: entry for entry in advertised}
    assert catalog.keys() >= REQUIRED_ACTIONS, REQUIRED_ACTIONS - catalog.keys()
    initial = call("client.settings.get", include_choices=True)
    assert initial["themes"] and isinstance(initial["fonts"], list)
    assert isinstance(initial["capabilities"]["blur_supported"], bool)
    values = {
        "client.setting.interface.appearance.scheme": "dark",
        "client.setting.interface.appearance.tint": False,
        "client.setting.interface.pane_padding.horizontal": 12,
        "client.setting.interface.pane_padding.vertical": 8,
        "client.setting.interface.toolbar.layout": "left",
        "client.setting.interface.window.sidebar_state": "alwaysOpen",
        "client.setting.interface.window.sidebar_width": 222,
        "client.setting.interface.window.plugin_sidebar_width": 280,
        "client.setting.terminal.typography.size": 13.5,
        "client.setting.terminal.cursor.style": "bar",
        "client.setting.terminal.cursor.force": True,
        "client.setting.terminal.cursor.interval": 750,
    }
    for name in values:
        assert "value" in catalog[name]["args"]["properties"], name
    saved = call("client.settings.set", values=values)
    assert all(saved["values"][name] == value for name, value in values.items())
    assert call("client.settings.get", names=list(values))["values"] == values
    before = call("client.settings.get")["values"]
    rejected(
        call,
        "client.settings.set",
        values={
            "client.setting.interface.appearance.scheme": "light",
            "client.setting.terminal.typography.size": 1000,
        },
    )
    assert call("client.settings.get")["values"] == before

    direct = {
        "client.setting.terminal.typography.font": "",
        "client.setting.terminal.typography.size": 14.5,
        "client.setting.terminal.cursor.style": "underline",
        "client.setting.interface.toolbar.layout": "bottom",
        "client.setting.interface.window.sidebar_state": "alwaysClosed",
    }
    for name, value in direct.items():
        call(name, value=value)
    assert call("client.settings.get", names=list(direct))["values"] == direct
    persisted = json.loads((directory / "rexorz/preferences.json").read_text())
    assert persisted["font_size"] == 14.5
    assert persisted["toolbar_layout"] == "bottom"
    assert (
        persisted["options"]["client.setting.interface.window.sidebar_state"]
        == "alwaysClosed"
    )
    for name in (
        "client.setting.terminal.advanced_fonts.ligatures",
        "client.setting.interface.keyboard_trackpad.use_gestures",
        "client.setting.terminal.cursor.force",
    ):
        current = call("client.settings.get", names=[name])["values"][name]
        assert call(name)["values"][name] is not current
        assert call(name)["values"][name] is current
    line = "client.setting.terminal.typography.line_height"
    assert call(line, value=2.5)["values"][line] == 2.5
    assert call(line, decrease=2)["values"][line] == 0.5
    assert call(line, reset=True)["values"][line] == initial["defaults"][line]
    interval = "client.setting.terminal.cursor.interval"
    assert call(interval, increase=2)["values"][interval] == 850
    assert call(interval, value=-10)["values"][interval] == 1
    call(interval, value=values[interval])
    check_documents(call, catalog)
    check_shortcuts(call, perform)
    check_plugin_configuration(directory, call)
    print(
        "PASS: typed settings, atomic validation, document CRUD, shortcuts and plugin configuration",
        flush=True,
    )


def check_documents(call, catalog):
    for kind, field, collection, title in (
        ("custom_action", "action", "actions", "title"),
        ("layout", "template", "templates", "name"),
    ):
        prefix = "client." + kind
        example = copy.deepcopy(catalog[prefix + ".create"]["args"]["examples"][0])
        document = example[field]
        identity = document["id"]
        assert not any(
            item["id"] == identity for item in call(prefix + ".list")[collection]
        )
        created = call(prefix + ".create", **example)[field]
        assert call(prefix + ".get", id=identity)[field] == created
        updated = copy.deepcopy(created)
        updated[title] = "Agent Smoke Updated"
        receipt = call(prefix + ".update", id=identity, **{field: updated})
        assert receipt[field][title] == updated[title]
        assert call(prefix + ".get", id=identity)[field] == receipt[field]
        if kind == "layout":
            assigned = call("client.layout.assign", id=identity)
            assert assigned["default_session_layout"] == identity
            assigned = call("client.layout.assign", host="local", id=identity)
            assert assigned["host_defaults"]["local"] == identity
        assert call(prefix + ".delete", id=identity)["deleted"] == identity
        remaining = call(prefix + ".list")
        assert not any(item["id"] == identity for item in remaining[collection])
        if kind == "layout":
            assert remaining["default_session_layout"] is None
            assert "local" not in remaining["host_defaults"]


def check_shortcuts(call, perform):
    action = "client.settings"

    def bindings_after(save):
        # The override is saved immediately. Rex recomputes effective keys asynchronously.
        current = call("client.shortcuts.get", action=action)
        assert current["overrides"] == save["overrides"]
        return current["bindings"]

    original = call("client.shortcuts.get", action=action)
    keys = ["ctrl+alt+shift+f11"]
    saved = call(
        "client.shortcuts.set", action=action, keys=keys, previous_keys=["cmd+,"]
    )
    assert saved["saved"]
    assert saved["overrides"] == [
        {
            "name": "recorded-shortcuts",
            "bindings": [{"action": action, "keys": keys}],
            "removals": [{"action": action, "keys": ["cmd+,"]}],
        }
    ]
    until(
        "new shortcut becomes effective",
        lambda: any(binding["keys"] == keys for binding in bindings_after(saved)),
    )
    perform("client.shortcuts.copy_as_lua")
    with closing(Display()) as display:
        lua = read_clipboard(display)
    print(lua, flush=True)
    assert sorted(line for line in lua.splitlines() if line.startswith("rex.")) == [
        'rex.bind("ctrl+alt+shift+f11", "client.settings")',
        'rex.unbind("cmd+,", "client.settings")',
    ]
    if shutil.which("luac"):
        subprocess.run(["luac", "-p", "-"], input=lua, text=True, check=True)
    removed = call("client.shortcuts.remove", action=action, keys=keys)
    assert removed["saved"]
    assert removed["overrides"] == [{**saved["overrides"][0], "bindings": []}]
    until(
        "removed shortcut stops being effective",
        lambda: not any(binding["keys"] == keys for binding in bindings_after(removed)),
    )
    reset = call("client.shortcuts.reset", action=action)
    assert reset["saved"]
    assert reset["overrides"] == [
        {"name": "recorded-shortcuts", "bindings": [], "removals": []}
    ]
    until(
        "reset restores the original bindings",
        lambda: bindings_after(reset) == original["bindings"],
    )
    perform("client.shortcuts.copy_as_lua")
    with closing(Display()) as display:
        assert read_clipboard(display) == lua, "Empty overrides replaced the clipboard"
    print("PASS action client.shortcuts.copy_as_lua", flush=True)


def check_plugin_configuration(directory, call):
    bars = call("client.bars.get")
    compact = next(preset for preset in bars["presets"] if preset["id"] == "compact")
    assert call("client.bars.set", preset="compact")["config"] == compact["config"]
    assert call("client.bars.set", config=bars["config"])["config"] == bars["config"]
    assert isinstance(call("client.plugins.list")["plugins"], list)
    source = directory / "agent-settings-plugin"
    source.mkdir()
    manifest = {
        "id": "agent-settings-fixture",
        "name": "Agent Settings Fixture",
        "command": ["true"],
        "enabled": False,
        "settings": [
            {"key": "flag", "title": "Flag", "type": "bool", "default": False},
            {"key": "label", "title": "Label", "type": "string", "default": "Default"},
            {
                "key": "count",
                "title": "Count",
                "type": "integer",
                "min": 1,
                "max": 5,
                "default": 1,
            },
        ],
    }
    (source / "plugin.json").write_text(json.dumps(manifest))
    installed = call("client.plugins.install", path=str(source))
    assert installed["id"] == manifest["id"] and installed["enabled"] is False
    values = {"flag": True, "label": 'Agent "settings"', "count": 3}
    assert (
        call("client.plugins.configure", id=manifest["id"], values=values)["config"]
        == values
    )
    rejected(
        call,
        "client.plugins.configure",
        id=manifest["id"],
        values={"flag": False, "unknown": 1},
    )
    assert call("client.plugins.list", id=manifest["id"])["config"] == values
    assert (
        call("client.plugins.enable", id=manifest["id"], enabled=True)["enabled"]
        is True
    )
    assert (
        call("client.plugins.enable", id=manifest["id"], enabled=False)["enabled"]
        is False
    )
