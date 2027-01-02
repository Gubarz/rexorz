"""Verify the native Sessions list geometry and automatic tab names."""

import json
import os

from PIL import ImageGrab
from Xlib import X
from Xlib.ext import xtest

from prior_settings import settings_click, settings_words
from tab_controls import tab_close_points


def check_sidebar_layout(directory, rex, workspace, close_window, display, until, key):
    narrow, wide = 172, 320
    sidebar_start = 42 + 4  # Docked toolbar and workspace inset.
    prefs = directory / "rexorz" / "preferences.json"
    prefs.parent.mkdir(exist_ok=True)
    prefs.write_text(
        json.dumps(
            {
                "toolbar_layout": "left",
                "sidebar_visible": True,
                "sidebar_width": narrow,
                "options": {"client.setting.interface.animation.style": "off"},
            }
        )
    )

    def new_session(name, *command):
        return json.loads(rex("new", name, "--json", "--", *command))["session_id"]

    jupiter = new_session("Jupiter", "/bin/bash", "--noprofile", "--norc")
    neptune = new_session(
        "Neptune",
        "/usr/bin/python3",
        "-c",
        "import time; print('NeptuneReady', flush=True); time.sleep(300)",
    )
    rex(
        "api",
        "call",
        "-s",
        jupiter,
        "session.move",
        json.dumps(
            {
                "session_id": jupiter,
                "before_session_id": neptune,
            }
        ),
    )
    view = json.loads(rex("api", "call", "-s", jupiter, "session.view"))["windows"][0]
    window_id, block_id = view["window_id"], view["focused_block_id"]
    process, window = workspace("--session", jupiter)

    def rename(name, session=jupiter, tab=window_id):
        rex(
            "api",
            "call",
            "-s",
            session,
            "session.set_window_label",
            json.dumps(
                {
                    "window_id": tab,
                    "label": name,
                }
            ),
        )

    def osc_title(name):
        rex("send", "-s", jupiter, "-b", block_id, f"printf '\\033]0;{name}\\007'\n")

    def positions():
        sidebar = {}
        pane = set()
        for word, px, py in settings_words(window, display):
            if px < sidebar_start + width:
                sidebar[word] = py
            else:
                pane.add(word)
        return sidebar, pane

    def close_button(width, row_y):
        return next(
            (
                px
                for px, py in tab_close_points(
                    window, display, sidebar=True, sidebar_width=sidebar_start + width
                )
                if abs(py - row_y) < 6
            ),
            None,
        )

    width = narrow
    rename("Evergreen")
    neptune_tab = json.loads(rex("api", "call", "-s", neptune, "session.view"))[
        "windows"
    ][0]
    rename("Comet", neptune, neptune_tab["window_id"])
    # Comet fits at both widths. Evergreen is ellipsized in the narrow sidebar.
    narrow_rows = until(
        "named tab and both expanded session headings",
        lambda: (
            rows
            if {"jupiter", "comet", "neptune"} <= (rows := positions()[0]).keys()
            else None
        ),
    )
    narrow_close = until(
        "narrow tab close button",
        lambda: close_button(narrow, narrow_rows["comet"]),
    )

    origin = display.screen().root.translate_coords(window, 0, 0)
    xtest.fake_input(
        display, X.MotionNotify, x=origin.x + sidebar_start + narrow, y=origin.y + 140
    )
    xtest.fake_input(display, X.ButtonPress, 1)
    display.sync()
    xtest.fake_input(
        display, X.MotionNotify, x=origin.x + sidebar_start + wide, y=origin.y + 140
    )
    display.sync()
    xtest.fake_input(display, X.ButtonRelease, 1)
    display.sync()
    until(
        "sidebar width saved on release",
        lambda: json.loads(prefs.read_text())["sidebar_width"] == wide,
    )
    width = wide
    wide_rows = positions()[0]
    wide_close = until(
        "wide tab close button", lambda: close_button(wide, wide_rows["comet"])
    )
    gap = wide_rows["neptune"] - wide_rows["evergreen"]
    assert wide_close - narrow_close >= wide - narrow - 6 and 0 < gap <= 40, (
        f"Sidebar width grew by {wide - narrow}px, close button moved {wide_close - narrow_close}px, "
        f"next session is {gap}px below the tab row"
    )

    osc_title("Blackbird")

    def names_match(tab, title):
        sidebar, pane = positions()
        return tab in sidebar and title in pane

    until(
        "custom tab label survives a live pane title change",
        lambda: names_match("evergreen", "blackbird"),
    )
    rename("")
    until(
        "clearing custom label restores the pane title",
        lambda: names_match("blackbird", "blackbird"),
    )
    osc_title("Sequoia")
    until("automatic tab name updates live", lambda: names_match("sequoia", "sequoia"))

    def navigate(description, marker, *keys):
        key(*keys)
        until(description, lambda: marker in positions()[1])

    navigate("Next Tab reaches Neptune", "neptuneready", "Control_L", "Tab")
    navigate("Previous Tab reaches Jupiter", "sequoia", "Control_L", "Shift_L", "Tab")
    navigate("second sidebar tab is in Neptune", "neptuneready", "Super_L", "2")
    navigate("first sidebar tab is in Jupiter", "sequoia", "Super_L", "1")

    def both_program_icons():
        rows, _ = positions()
        for session, color in (("jupiter", (83, 137, 87)), ("neptune", (80, 126, 154))):
            if (heading := rows.get(session)) is None:
                return None
            y = heading + gap
            x = sidebar_start
            sample = ImageGrab.grab(
                (x, int(y) - 9, x + 42, int(y) + 10),
                xdisplay=os.environ["DISPLAY"],
            ).convert("RGB")
            if not any(pixel == color for _, pixel in sample.getcolors(42 * 19)):
                return None
        return rows

    rows = until("icons for both expanded sessions", both_program_icons)
    settings_click(display, sidebar_start + 100, rows["neptune"] + gap)
    until(
        "Neptune selected from the Sessions sidebar",
        lambda: "neptuneready" in positions()[1],
    )
    until("both session icons remain after switching", both_program_icons)

    (client,) = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))[
        "clients"
    ]

    def current_session_only(enabled):
        rex(
            "-C",
            client["client_id"],
            "do",
            "-s",
            neptune,
            "client.setting.interface.tab_behavior.go_to_tab_current_session",
            "--args",
            json.dumps({"value": enabled}),
        )

    current_session_only(True)
    key("Super_L", "t")
    until(
        "second Neptune tab is active",
        lambda: json.loads(rex("api", "call", "-s", neptune, "session.view"))[
            "active_window_id"
        ]
        != neptune_tab["window_id"]
        and "neptuneready" not in positions()[1],
    )
    navigate("local numbering starts in Neptune", "neptuneready", "Super_L", "1")
    current_session_only(False)
    navigate(
        "Previous Tab still crosses sessions", "sequoia", "Control_L", "Shift_L", "Tab"
    )
    navigate("Next Tab still crosses sessions", "neptuneready", "Control_L", "Tab")

    header = until("Sessions header is visible", lambda: positions()[0].get("sessions"))
    sidebar_edge = sidebar_start + width
    settings_click(display, wide_close - 26, header)

    def filter_open():
        return any(
            "filter" in word and x > sidebar_start + 100 and 42 < y < 100
            for word, x, y in settings_words(window, display)
        )

    until("right-aligned search opens the filter", filter_open)
    settings_click(display, 780, 430)
    until("click away closes the tab filter", lambda: not filter_open())
    key("Super_L", "Alt_L", "f")
    until("default shortcut focuses the tab filter", filter_open)
    key("Escape")
    until("Escape closes the shortcut-opened tab filter", lambda: not filter_open())

    def session_count():
        return len(json.loads(rex("ls", "--json"))["sessions"])

    count = session_count()
    local = until("Local host heading is visible", lambda: positions()[0].get("local"))
    # The Activity toggle and New Session glyphs should center above the tab ×.
    for label, y in (("Activity", header), ("New Session", local)):
        icon = ImageGrab.grab(
            (wide_close - 12, int(y) - 9, wide_close + 13, int(y) + 9),
            xdisplay=display.get_display_name(),
        ).convert("L")
        background = icon.getpixel((0, 0))
        ink = icon.point(
            lambda v, bg=background: 255 if abs(v - bg) > 30 else 0
        ).getbbox()
        assert (
            ink and abs((ink[0] + ink[2] - 1) / 2 - 12) <= 1
        ), f"{label} is off the tab close column: {ink}"
    settings_click(display, wide_close, local)
    until("host plus adds a session", lambda: session_count() == count + 1)

    sessions = json.loads(rex("ls", "--json"))["sessions"]
    rex("kill", *(session["session_id"] for session in sessions))

    def empty_host_new_session():
        return next(
            (
                (x, y)
                for word, x, y in settings_words(window, display)
                if word == "new" and sidebar_start < x < sidebar_edge and y > header
            ),
            None,
        )

    settings_click(
        display, *until("empty host New Session row", empty_host_new_session)
    )
    until("empty host row creates its first session", lambda: session_count() == 1)
    close_window(process, window)
