"""Exercise gesture, scroll, split and shell preferences in a running workspace."""

import json


def check_settings_effects(directory, perform, rex, session, view, key, until):
    config = directory / "rexorz" / "preferences.json"

    def set_value(suffix, value):
        action = "client.setting." + suffix
        perform(action, value=value)
        until(
            f"{action} saved as {value!r}",
            lambda: config.exists()
            and json.loads(config.read_text())["options"].get(action) == value,
        )

    for option, values in (
        ("interface.window.sidebar_swipe", ["off", "optionSwipe", "swipe"]),
        ("interface.keyboard_trackpad.use_gestures", [False, True]),
        ("terminal.scrolling.smooth", [True, False]),
        ("terminal.scrolling.show_scrollbar", [False, True]),
    ):
        for value in values:
            set_value(option, value)

    # Open workspace tabs with physical keyboard shortcuts and measure the root
    # divider when the right-hand terminal is split into two equal children.
    def split_right(expected_count):
        previous = view()["focused_block_id"]
        key("Super_L", "d")
        until(
            f"{expected_count} panes after the Split Right shortcut",
            lambda: len(view()["layers"][0]["blocks"]) == expected_count
            and view()["focused_block_id"] != previous,
        )

    def split_ratio():
        return view()["layers"][0]["layout"]["split"]["ratio"]

    set_value("interface.splits_focus.autobalance", False)
    split_right(2)
    split_right(3)
    assert abs(split_ratio() - 0.5) < 0.01, split_ratio()

    startup = [
        "/bin/sh",
        "-c",
        """printf 'REX argument <%s>\\n' "$1"; exec cat""",
        "rex-settings-test",
        "two words; $HOME",
    ]
    set_value("terminal.shell.command", startup)
    previous = view()["window_id"]
    key("Super_L", "t")
    until("physical New Tab shortcut", lambda: view()["window_id"] != previous)
    target = view()["focused_block_id"]
    until(
        "preferred shell started with its exact argument",
        lambda: "REX argument <two words; $HOME>"
        in rex("capture", "--trim", "-s", session, "-b", target),
    )
    set_value("terminal.shell.command", [])
    set_value("interface.splits_focus.autobalance", True)
    split_right(2)
    split_right(3)
    until(
        "automatic balance after splitting", lambda: abs(split_ratio() - 1 / 3) < 0.01
    )
