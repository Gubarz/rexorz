"""Run native custom-action shortcuts against a private Rex server."""

import json
from pathlib import Path
import time


def prepare(directory):
    root = directory / "rexorz"
    root.mkdir(exist_ok=True)
    actions = [
        {
            "id": "select",
            "title": "Select text",
            "shell": "none",
            "capture": "output_file",
            "command": [
                "/bin/sh",
                "-c",
                "printf 'first-file\\n' > \"$REXORZ_OUTPUT_FILE\"",
            ],
        },
        {
            "id": "report",
            "title": "Capture report",
            "shell": "none",
            "capture": "screen_output",
            "placement": {
                "kind": "split",
                "direction": "horizontal",
                "side": "after",
                "ratio": 0.4,
            },
            "command": ["/bin/sh", "-c", "printf 'second-screen'"],
        },
        {
            "id": "cancel",
            "title": "Cancel action",
            "shell": "none",
            "capture": "output_file",
            "command": [
                "/bin/sh",
                "-c",
                "printf 'should-not-arrive' > \"$REXORZ_OUTPUT_FILE\"; exit 130",
            ],
        },
        {
            "id": "wait",
            "title": "Wait for target to close",
            "shell": "none",
            "capture": "static_template",
            "template": "wrong-target",
            "placement": {"kind": "tab"},
            "command": ["/bin/sh", "-c", "sleep 1"],
        },
        {
            "id": "submit",
            "title": "Submit output",
            "shell": "none",
            "capture": "static_template",
            "template": "submitted-by-action",
            "command": ["/bin/true"],
            "submit": True,
        },
        {
            "id": "lua",
            "title": "Type through a workflow",
            "lua": "\n".join(
                f'rex.client.queue("pane.send_key", {{key="{key}"}})' for key in "lua"
            ),
        },
    ]
    (root / "custom_actions.json").write_text(json.dumps({"actions": actions}))
    (root / "shortcuts.json").write_text(
        json.dumps(
            {
                "bindings": [
                    {
                        "keys": [f"ctrl+alt+{key}"],
                        "action": "client.custom_action.run",
                        "args": {"id": action["id"]},
                    }
                    for key, action in zip("789065", actions, strict=True)
                ]
            }
        )
    )


def exercise(rex, client, session, key, until):
    def state():
        return json.loads(rex("api", "call", "-s", session, "session.view"))

    def blocks():
        return [
            block["block_id"]
            for window in state()["windows"]
            for layer in window["layers"]
            for block in layer["blocks"]
        ]

    def screen(block):
        return rex("capture", "-s", session, "-b", block, "--trim", "--unwrap")

    prior = blocks()[0]

    def terminal_owner():
        return json.loads(
            rex(
                "api",
                "call",
                "-s",
                session,
                "com.superlogical.terminal.size",
                json.dumps({"block_id": prior, "args": {}}),
            )
        ).get("owner")

    until("action target shell ready", lambda: "draft>" in screen(prior))
    until("desktop owns the action target", lambda: terminal_owner() == client)
    key("Control_L", "Alt_L", "5")
    until(
        "Lua workflow typed into the focused shell",
        lambda: "draft> lua" in screen(prior),
    )
    key("Control_L", "u")
    key("Control_L", "Alt_L", "7")
    until("file output pasted as a draft", lambda: "draft> first-file" in screen(prior))
    assert "SUBMITTED" not in screen(prior)
    key("Control_L", "u")
    key("Control_L", "Alt_L", "8")
    until(
        "screen output pasted as a draft",
        lambda: "draft> second-screen" in screen(prior),
    )
    assert "SUBMITTED" not in screen(prior)
    key("Control_L", "u")
    key("Control_L", "Alt_L", "9")
    time.sleep(0.35)
    assert blocks() == [prior] and "should-not-arrive" not in screen(prior)

    key("Control_L", "Alt_L", "6")
    until(
        "explicit submit sends Enter to the target shell",
        lambda: "SUBMITTED submitted-by-action" in screen(prior),
    )

    fallback = json.loads(
        rex(
            "api",
            "call",
            "-s",
            session,
            "session.new_window",
            json.dumps(
                {
                    "layout": {
                        "block": {
                            "flavor": "com.superlogical.terminal.shell",
                            "options": {
                                "shell": "none",
                                "command": ["/bin/bash", "--noprofile", "--norc"],
                            },
                        }
                    }
                }
            ),
        )
    )["block_ids"][0]
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.focus_block",
        json.dumps({"block_id": prior}),
    )

    def start_targeted():
        import subprocess

        try:
            value = rex(
                "-C",
                client,
                "do",
                "-s",
                session,
                "-b",
                prior,
                "client.custom_action.run",
                "--args",
                '{"id":"wait"}',
            )
        except subprocess.CalledProcessError as error:
            if "not focused" in error.output:
                return None
            raise
        return json.loads(value)["block_id"]

    temporary = until("static action opened a new tab", start_targeted)
    assert temporary not in {prior, fallback}
    rex("api", "call", "-s", session, "block.close", json.dumps({"block_id": prior}))
    until(
        "static action completed after its original target closed",
        lambda: temporary not in blocks(),
    )
    assert "wrong-target" not in screen(fallback)
    for directory in (Path.home(), Path.home() / "runtime"):
        assert not list(directory.glob("rexorz-action-*"))
    print(
        "PASS hotkey file output, screen capture, explicit submit, escape exit and target closure",
        flush=True,
    )
