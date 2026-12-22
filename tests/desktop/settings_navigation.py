"""Exercise Linux Settings navigation through the visible controls and X11 mouse button 8."""

import json
import os
import subprocess

from PIL import Image, ImageChops, ImageGrab
from Xlib import X
from Xlib.ext import xtest

from prior_settings import settings_click, settings_dialog_ok, settings_words, words


def check_palette_row_width(display, key, until):
    width = display.get_input_focus().focus.get_geometry().width
    middle = width // 2
    key("Super_L", "Shift_L", "p")

    def first_rows():
        labels = {
            word: int(y) for word, _, y in words((middle - 258, 98, middle - 180, 280))
        }
        if {"work", "new", "change"} <= labels.keys():
            return labels["work"], labels["new"], labels["change"]

    heading, selected, other = until(
        "Work heading, New Session and Change Session", first_rows
    )
    p = ImageGrab.grab((0, 0, width, 280), xdisplay=display.get_display_name()).load()
    # The heading background runs uninterrupted from the middle to the panel border.
    right = next(x for x in range(middle, width) if p[x, heading] != p[middle, heading])
    probe = right - 13  # Between the shortcut and the rounded end of the row.
    assert p[probe, selected] == p[middle, selected] != p[probe, other], (
        "New Session selection should fill the row",
        right,
    )
    badge_edges = [
        next((x for x in range(probe, middle, -1) if p[x, y] != p[probe, y]), middle)
        for y in (selected, other)
    ]
    assert (
        min(badge_edges) >= right - 28 and abs(badge_edges[0] - badge_edges[1]) <= 2
    ), ("Shortcut badges should align at the right edge", right, badge_edges)
    key("Escape")


def check_settings_navigation(
    directory, perform, display, key, titled_window, dismiss, until
):
    dev_id = "client.setting.developer.mode.enabled"
    anchor_id = "client.setting.developer.experimental.terminal_anchor"
    socket_id = "client.setting.remote_hosts.ssh.custom_path"
    config = directory / "rexorz" / "preferences.json"
    check_palette_row_width(display, key, until)

    def open_settings(action=None):
        if action is None:
            key("Super_L", "comma")
        else:
            perform(action)
        window = until("Rexorz Settings", lambda: titled_window("Rexorz Settings"))
        window.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)
        display.sync()
        return window

    window = open_settings()

    def read():
        return settings_words(window, display)

    def heading(title):
        expected = title.lower().split()

        def matches():
            width = window.get_geometry().width
            words = sorted(
                (x, text)
                for text, x, y in read()
                if width * 0.4 < x < width * 0.85 and y < 44
            )
            return [text for _, text in words] == expected

        until(
            "Settings heading " + title,
            matches,
        )

    def back_button():
        # Find the painted chevron in the leading 44px of the detail header.
        # Locate the sidebar boundary from the two background colors at its top.
        width = window.get_geometry().width
        strip = ImageGrab.grab(
            (0, 0, width, 44), xdisplay=display.get_display_name()
        ).convert("RGB")
        background = strip.getpixel((width // 2, 3))
        leading = next(
            (x for x in range(width // 2) if strip.getpixel((x, 3)) == background), None
        )
        if leading is None:
            return None
        region = strip.crop((leading, 10, leading + 44, 34))
        contrast = ImageChops.difference(
            region, Image.new("RGB", region.size, background)
        )
        glyph = (
            contrast.convert("L")
            .point(lambda value: 255 if value > 65 else 0)
            .getbbox()
        )
        if glyph and 4 <= glyph[2] - glyph[0] <= 12 and 8 <= glyph[3] - glyph[1] <= 18:
            return leading + (glyph[0] + glyph[2]) // 2, 10 + (glyph[1] + glyph[3]) // 2

    def word_position(label, sidebar=False):
        def find():
            for text, x, y in read():
                if text == label.lower() and (
                    (x < 170) if sidebar else (x > 180 and y > 60)
                ):
                    return x, y

        return until("visible Settings control " + label, find)

    def choose(label, sidebar=False):
        settings_click(display, *word_position(label, sidebar))

    def mouse_back(x=430, y=300):
        # GPUI receives a standard Linux browser Back button over this window.
        settings_click(display, x, y, button=8)

    def saved_option(option):
        if config.exists():
            return json.loads(config.read_text())["options"].get(option)
        return None

    def developer_mode():
        return saved_option(dev_id) is True

    def popup_ok():
        return until(
            "settings pop-up OK button", lambda: settings_dialog_ok(window, display)
        )

    def dismiss_popup():
        until("settings pop-up closed", lambda: not settings_dialog_ok(window, display))

    heading("Interface")
    assert back_button() is None
    for _ in range(6):
        settings_click(display, 400, 375, button=5)
    word_position("Splits")
    word_position("Padding")
    choose("Developer", sidebar=True)
    heading("Developer")
    assert (
        back_button() is None
    ), "Top-level categories should have no drill-down chevron"
    # Locate the switch inside its painted row. Wide windows leave a variable
    # margin on each side of the centered content column.
    mode_x, mode_y = map(int, word_position("Mode"))
    row = ImageGrab.grab(
        (mode_x, mode_y, window.get_geometry().width - 12, mode_y + 1),
        xdisplay=display.get_display_name(),
    ).convert("RGB")
    background = Image.new("RGB", row.size, row.getpixel((row.width - 1, 0)))
    card = ImageChops.difference(row, background).getbbox()
    assert card, "Developer Mode row did not render"
    switch_x = mode_x + card[2] - 32
    settings_click(display, switch_x, mode_y)
    until("inline Developer Mode switch saved On", developer_mode)
    word_position("Switcher")
    key("Tab")
    choose("Mode")
    until("clicking the Developer Mode label saved Off", lambda: not developer_mode())
    heading("Developer")
    assert back_button() is None
    until(
        "experimental rows hidden on the Developer page",
        lambda: not any(text == "switcher" for text, _, _ in read()),
    )

    settings_click(display, mode_x, mode_y)
    until("clicking the Developer Mode label saved On", developer_mode)
    anchoring = word_position("Anchoring")
    general = word_position("General", sidebar=True)

    def bottom_choice():
        return next(
            ((x, y) for text, x, y in read() if text == "bottom" and x > 600), None
        )

    settings_click(display, *anchoring)
    until("Terminal Anchoring dropdown", bottom_choice)
    settings_click(display, *general)
    until("click outside closed the dropdown", lambda: not bottom_choice())
    heading("Developer")
    assert saved_option(anchor_id) is None

    settings_click(display, *anchoring)
    until("Terminal Anchoring dropdown reopened", bottom_choice)
    key("Down")
    key("Escape")
    until("Escape closed the dropdown", lambda: not bottom_choice())
    assert saved_option(anchor_id) is None

    settings_click(display, *anchoring)
    until("Bottom dropdown item", bottom_choice)
    key("End")
    key("Return")
    until(
        "dropdown saved Terminal Anchoring", lambda: saved_option(anchor_id) == "bottom"
    )
    heading("Developer")
    assert back_button() is None
    mouse_back()
    heading("Interface")
    mouse_back()
    heading("Interface")

    choose("Remote", sidebar=True)
    heading("Remote Hosts")
    word_position("Connect")
    socket = word_position("Socket")
    settings_click(display, *socket)
    popup_ok()
    for letter in "draft":
        key(letter)
    word_position("draft")
    key("Shift_L", "Left")
    key("Shift_L", "Left")
    key("Shift_L", "Right")
    key("x")
    assert saved_option(socket_id) is None, "Typing saved the unconfirmed path"
    saved_config = config.read_bytes()
    try:
        config.write_text("{")
        key("Return")
        word_position("save")
    finally:
        config.write_bytes(saved_config)
    settings_click(display, *popup_ok())
    until("SSH socket draft saved on retry", lambda: saved_option(socket_id) == "drafx")
    dismiss_popup()

    settings_click(display, *socket)
    popup_ok()
    key("Control_L", "a")
    key("Control_L", "c")
    key("End")
    key("Control_L", "c")
    key("Control_L", "v")
    key("Return")
    until(
        "copy with empty selection preserves clipboard",
        lambda: saved_option(socket_id) == "drafxdrafx",
    )
    dismiss_popup()
    heading("Remote Hosts")

    # The health display must query the selected agent and recheck a live change.
    agent_socket = directory / "audit-agent.sock"
    agent = subprocess.Popen(
        ["ssh-agent", "-D", "-a", str(agent_socket)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        until("private SSH agent socket", agent_socket.is_socket)
        perform(socket_id, value=str(agent_socket))
        perform("client.setting.remote_hosts.ssh.agent", value="Custom")
        word_position("connected")
        word_position("keys")
        identity = directory / "audit-agent-key"
        subprocess.run(
            ["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-f", str(identity)],
            check=True,
            timeout=5,
        )
        subprocess.run(
            ["ssh-add", str(identity)],
            check=True,
            timeout=5,
            env={**os.environ, "SSH_AUTH_SOCK": str(agent_socket)},
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        recheck = word_position("Again")
        settings_click(display, *recheck)
        word_position("key")
    finally:
        agent.terminate()
        agent.wait(timeout=5)
    settings_click(display, *recheck)
    word_position("unavailable")

    choose("General", sidebar=True)
    heading("General")
    mouse_back()
    heading("Remote Hosts")
    mouse_back()
    heading("Interface")
    assert developer_mode()

    # Narrowing the window collapses the labels into a category icon rail.
    _, general_y = word_position("General", sidebar=True)
    window.configure(width=580, height=460)
    display.sync()
    until(
        "compact Settings layout",
        lambda: not any(
            text == "general" and x < 170 and abs(y - general_y) < 12
            for text, x, y in read()
        ),
    )
    settings_click(display, 28, general_y)
    heading("General")
    mouse_back()
    heading("Interface")

    dismiss(window)
    until("Settings closed", lambda: not titled_window("Rexorz Settings"))
    window = open_settings("client.setting.terminal.typography.font")
    popup_ok()
    word_position("Default")
    key("Escape")
    dismiss_popup()
    heading("Terminal")
    window.configure(width=580, height=460)
    display.sync()

    key("Control_L", "f")
    for letter in "toolbar":
        key(letter)
    result = until(
        "matching setting in compact search",
        lambda: next(
            ((x, y) for text, x, y in read() if text == "layout" and 4 < x < 171),
            None,
        ),
    )
    settings_click(display, *result)
    heading("Interface")
    key("Escape")
    settings_click(display, 22, 20)
    for letter in "appearance":
        key(letter)
    key("Return")
    heading("Appearance")
    key("Escape")
    edit = until(
        "Edit Theme button",
        lambda: next(
            (
                (x, y)
                for text, x, y in read()
                if text == "edit" and 60 < x < 560 and y > 65
            ),
            None,
        ),
    )
    settings_click(display, *edit)
    heading("Edit Theme")

    def compact_chevron():
        button = back_button()
        return button if button and button[0] < 120 else None

    settings_click(display, *until("compact Theme Editor chevron", compact_chevron))
    heading("Appearance")
    key("Control_L", "f")
    for letter in "extended":
        key(letter)
    key("Return")
    word_position("extended")
    key("Escape")

    border = "client.setting.interface.active_panes.active_border"
    opacity = border + "_opacity"
    perform(border, value=True)
    window.configure(width=930, height=720)
    display.sync()
    key("Control_L", "f")
    for letter in "highlight opacity":
        key("space" if letter == " " else letter)
    choose("Opacity", sidebar=True)
    _, opacity_y = word_position("Opacity")
    settings_click(display, 707, opacity_y)
    tapped = until(
        "an immediate press and release saves opacity",
        lambda: value
        if isinstance(value := saved_option(opacity), int) and 15 < value < 85
        else None,
    )

    xtest.fake_input(display, X.MotionNotify, x=720, y=int(opacity_y))
    xtest.fake_input(display, X.ButtonPress, 1)
    display.sync()
    try:
        xtest.fake_input(display, X.MotionNotify, x=990, y=int(opacity_y))
    finally:
        xtest.fake_input(display, X.ButtonRelease, 1)
        display.sync()
    xtest.fake_input(display, X.MotionNotify, x=450, y=int(opacity_y))
    display.sync()
    reached_edge = until(
        "releasing outside Settings finishes the drag",
        lambda: value
        if isinstance(value := saved_option(opacity), int) and value > tapped
        else None,
    )
    settings_click(display, 900, opacity_y)
    read()
    assert saved_option(opacity) == reached_edge, "An unrelated click changed opacity"
    dismiss(window)
    until("Settings closed", lambda: not titled_window("Rexorz Settings"))
