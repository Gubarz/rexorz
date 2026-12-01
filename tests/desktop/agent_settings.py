"""Exercise advertised settings actions through Rex without UI automation."""

import json
import subprocess

REQUIRED_ACTIONS = {
    "client.settings.get",
    "client.settings.set",
    "client.shortcuts.get",
    "client.shortcuts.set",
    "client.shortcuts.remove",
    "client.shortcuts.reset",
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
    check_shortcuts(call)
    print(
        "PASS: agent settings controls",
        flush=True,
    )


def check_shortcuts(call):
    action = "client.settings"
    original = call("client.shortcuts.get", action=action)
    keys = ["ctrl+alt+shift+f11"]
    assert call("client.shortcuts.set", action=action, keys=keys)["saved"]
    changed = call("client.shortcuts.get", action=action)
    assert any(binding["keys"] == keys for binding in changed["bindings"])
    assert call("client.shortcuts.remove", action=action, keys=keys)["saved"]
    removed = call("client.shortcuts.get", action=action)
    assert not any(binding["keys"] == keys for binding in removed["bindings"])
    assert call("client.shortcuts.reset", action=action)["saved"]
    assert (
        call("client.shortcuts.get", action=action)["bindings"] == original["bindings"]
    )
