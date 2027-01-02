"""Exercise the rendered workspace toolbar and pane header with native pointer input."""

import io
import json
import subprocess
from itertools import groupby
from time import monotonic, sleep

from PIL import ImageGrab
from Xlib import X, XK

from prior_settings import settings_click, settings_words, words


def plus_position(image):
    # The private 1x display renders the 12px plus at the center of the toolbar.
    # Look for four arms and four empty diagonals across either color scheme.
    p = image.load()
    for x in range(image.width - 7, 26, -1):
        arms = [p[x - 4, 22], p[x + 4, 22], p[x, 18], p[x, 27]]
        corners = [p[x - 4, 18], p[x + 4, 18], p[x - 4, 27], p[x + 4, 27]]
        if min(arms) - max(corners) > 32 or min(corners) - max(arms) > 32:
            return x
    return None


def check_tab_controls(
    window, display, perform, view, order, key, terminal_size, until
):
    def capture():
        width = window.get_geometry().width
        return ImageGrab.grab(
            (0, 0, width, 78), xdisplay=display.get_display_name()
        ).convert("L")

    def click(x, y):
        settings_click(display, x, y)
        display.screen().root.warp_pointer(400, 120)
        display.sync()

    def header_buttons():
        # Each pane action has one distinct inked silhouette near the right edge.
        image = capture()
        p = image.load()
        columns = [
            x
            for x in range(image.width - 135, image.width - 12)
            if any(abs(p[x, y] - p[x, 53]) > 30 for y in range(56, 73))
        ]
        runs = []
        for column in columns:
            if not runs or column - runs[-1][-1] > 5:
                runs.append([])
            runs[-1].append(column)
        return [(run[0] + run[-1]) // 2 for run in runs]

    def buttons(count):
        return until(
            f"{count} visible pane header actions",
            lambda: found if len(found := header_buttons()) == count else None,
        )

    def menu_lines():
        p = capture().load()
        rows = [
            y
            for y in range(12, 34)
            if all(abs(p[x, y] - p[37, y]) > 30 for x in range(44, 56))
        ]
        return len(list(groupby(enumerate(rows), lambda row: row[1] - row[0]))) == 3

    until("three horizontal menu strokes beside the sidebar button", menu_lines)
    first = view()["focused_block_id"]

    def columns():
        return terminal_size(first)["columns"]

    animation = "client.setting.interface.animation.style"
    perform(animation, value="off")
    full = until("terminal filling the workspace", lambda: (n := columns()) > 97 and n)
    click(18, 22)
    narrow = until(
        "button beside hamburger opens the sidebar",
        lambda: (n := columns()) < full and n,
    )

    def wait_for_heading(description, matches):
        previous = None

        def painted():
            nonlocal previous
            heading = capture().crop((5, 45, 74, 68)).tobytes()
            stable = heading == previous
            previous = heading
            return (
                heading if stable and matches(heading) and columns() == narrow else None
            )

        return until(description, painted)

    sessions = wait_for_heading("Sessions heading settled", lambda _: True)
    view_switch = (150, 59)
    click(*view_switch)
    activity = wait_for_heading(
        "view switch shows Activity", lambda heading: heading != sessions
    )
    click(*view_switch)
    wait_for_heading(
        "view switch returns to Sessions in the open sidebar",
        lambda heading: heading == sessions,
    )
    click(*view_switch)
    wait_for_heading("Activity heading restored", lambda heading: heading == activity)
    click(18, 22)
    until("toolbar button hides the sidebar", lambda: columns() == full)
    click(18, 22)
    wait_for_heading(
        "toolbar button reopens Activity", lambda heading: heading == activity
    )
    click(18, 22)
    until("toolbar button returns terminal to full width", lambda: columns() == full)
    perform(animation, value="snappy")
    print("PASS native sidebar visibility and Sessions/Activity view switching")

    lone = buttons(4)
    click(lone[0], 65)
    second = until(
        "split button created a pane",
        lambda: b if (b := view()["focused_block_id"]) != first else None,
    )
    until("the split animation settled", lambda: 0 < columns() < full)
    split = buttons(5)
    click(split[-3], 65)
    until("pane header zoom button", lambda: view().get("zoomed_block_id") == second)
    until(
        "the zoom animation settled", lambda: terminal_size(second)["columns"] == full
    )
    click(buttons(5)[-3], 65)
    until("pane header restore button", lambda: not view().get("zoomed_block_id"))
    until(
        "the restore animation settled", lambda: terminal_size(second)["columns"] < full
    )
    click(110, 155)
    until(
        "left pane selected before using the inactive pane's buttons",
        lambda: view()["focused_block_id"] == first,
    )
    click(buttons(5)[-1], 65)
    until(
        "one click closed the inactive right pane",
        lambda: view()["focused_block_id"] == first
        and all(
            block["block_id"] != second
            for layer in view()["layers"]
            for block in layer["blocks"]
        ),
    )
    buttons(4)

    def following_tab():
        image = capture()
        x = plus_position(image)
        if not x or x < 70:
            return None
        p = image.load()
        # At the top of the tab pill, its trailing margin should lie just before +.
        background = p[4, 9]
        if abs(p[x - 40, 9] - background) > 8 and abs(p[x - 10, 9] - background) < 5:
            return x
        return None

    one = until("add button immediately after the first tab", following_tab)
    assert one < window.get_geometry().width // 2, one
    selected_fill = capture().getpixel((one - 40, 9))
    click(one, 22)
    until("clicking add created a second tab", lambda: len(order()) == 2)
    two = until(
        "add followed the second tab",
        lambda: x if (x := following_tab()) and x > one + 35 else None,
    )
    assert two < window.get_geometry().width - 100, two

    click(50, 22)
    for char in "new tab":
        key("space" if char == " " else char)
    key("Return")
    until("left menu opened a working command palette", lambda: len(order()) == 3)

    for _ in range(6):
        perform("client.tab.new")
    until("overflowing tab row", lambda: len(order()) == 9)
    for width, count in ((930, 9), (720, 10)):
        window.configure(width=width, stack_mode=X.Above)
        display.sync()
        x = until(
            "add pinned near the trailing edge",
            lambda width=width: p
            if (p := plus_position(capture())) and p > width - 90
            else None,
        )
        click(x, 22)
        until(
            "pinned add created a new tab",
            lambda count=count: len(order()) == count + 1,
        )

    def shows_selected(sample_x):
        return abs(capture().getpixel((sample_x, 9)) - selected_fill) < 3

    try:
        until("newest active tab scrolled into view", lambda: shows_selected(x - 45))
    except AssertionError as error:
        from collections import Counter

        image = capture()
        values = [image.getpixel((column, 9)) for column in range(image.width)]
        raise AssertionError(
            (
                selected_fill,
                x,
                values[x - 45],
                Counter(values).most_common(12),
                view()["window_id"],
                order()[-1],
            )
        ) from error
    for _ in range(9):
        settings_click(display, x - 50, 22, button=4)
    until(
        "manual wheel scroll away from active tab", lambda: not shows_selected(x - 45)
    )
    perform("session.refresh")
    assert not shows_selected(x - 45), "refresh reset the user's tab scroll position"

    perform("client.tab.goto", index=1)
    until("first tab revealed after selection", lambda: shows_selected(one - 40))
    perform("client.tab.goto", index=-1)
    until("last tab revealed after selection", lambda: shows_selected(x - 45))
    print(
        "PASS native menu, adjacent and overflowing add, and conditional pane zoom controls"
    )


def tab_close_points(window, display, *, sidebar=False, sidebar_width=240):
    """Find the 8px diagonal crosses rendered in tab rows on the fixture's 1x display."""
    geometry = window.get_geometry()
    width, height = (
        (sidebar_width, geometry.height) if sidebar else (geometry.width, 42)
    )
    p = (
        ImageGrab.grab((0, 0, width, height), xdisplay=display.get_display_name())
        .convert("L")
        .load()
    )
    rows = range(52, height - 8) if sidebar else range(16, 23)
    points = []
    for y in rows:
        for x in range(30, width - 8):
            background = p[x + 3, y]
            if all(
                abs(p[x + dx, y + dy] - background) > 40
                for dy in range(8)
                for dx in (dy, 7 - dy)
            ) and all(
                abs(p[x + dx, y + dy] - background) < 18
                for dx, dy in ((0, 3), (7, 3), (3, 7), (3, -1), (-1, 3), (8, 3))
            ):
                points.append((x + 3, y + 3))
    return sorted(points, key=lambda point: point[1] if sidebar else point[0])


def check_session_reorder(window, display, rex, perform, view, key, until):
    from shutil import which
    from Xlib.ext import xtest
    from prior_settings import settings_words

    if not which("tesseract"):
        return
    first = json.loads(rex("new", "dragfirst", "--json"))["session_id"]
    second = json.loads(rex("new", "dragsecond", "--json"))["session_id"]
    focused = view()["focused_block_id"]
    perform("session.switch")

    def rows():
        items = {
            word: (x, y)
            for word, x, y in settings_words(window, display)
            if word in {"dragfirst", "dragsecond"}
        }
        return items if len(items) == 2 else None

    points = until("session picker lists two draggable sessions", rows)
    x, y = points["dragfirst"]
    tx, ty = points["dragsecond"]
    xtest.fake_input(display, X.MotionNotify, x=round(x), y=round(y))
    xtest.fake_input(display, X.ButtonPress, 1)
    display.sync()
    xtest.fake_input(display, X.MotionNotify, x=round(tx), y=round(ty + 8))
    display.sync()
    xtest.fake_input(display, X.ButtonRelease, 1)
    display.sync()

    def session_ids():
        return [
            item["session_id"] for item in json.loads(rex("ls", "--json"))["sessions"]
        ]

    until(
        "session drag updates server order",
        lambda: session_ids()[-2:] == [second, first],
    )
    until(
        "session picker displays the changed order",
        lambda: (items := rows()) and items["dragsecond"][1] < items["dragfirst"][1],
    )
    key("Escape")
    assert view()["focused_block_id"] == focused
    for session_id in (first, second):
        rex(
            "api",
            "call",
            "-s",
            session_id,
            "session.destroy",
            json.dumps({"session_id": session_id}),
        )
    print(
        "PASS native session drag changes server order and preserves focus", flush=True
    )


def check_tab_closes(
    window,
    display,
    rex,
    session,
    client,
    perform,
    view,
    order,
    key,
    until,
    workspace,
    close_window,
    dismiss_window,
    paint,
    painted,
):
    def buttons(count, *, sidebar=False):
        return until(
            f"{count} tab close buttons",
            lambda: points
            if len(points := tab_close_points(window, display, sidebar=sidebar))
            == count
            else None,
        )

    def live_blocks():
        return set(
            rex("block", "ls", "-s", session, "-q", "--short=false").splitlines()
        )

    def split_tab(label):
        previous = view()["window_id"]
        perform("client.tab.new")
        tab = until(
            "new tab", lambda: w if (w := view())["window_id"] != previous else None
        )
        rex("window", "rename", "-s", session, tab["window_id"], label)
        first = tab["focused_block_id"]
        perform("pane.split.right")
        second = until(
            "split pane focused",
            lambda: b if (b := view()["focused_block_id"]) != first else None,
        )
        return tab["window_id"], first, second

    def close_prompt_text():
        geometry = window.get_geometry()
        x, y = geometry.width // 2, geometry.height // 2
        crop = ImageGrab.grab(
            (x - 214, y - 60, x + 214, y + 57),
            xdisplay=display.get_display_name(),
        )
        image = io.BytesIO()
        crop.resize((1284, 351)).save(image, format="PNG")
        text = subprocess.check_output(
            ["tesseract", "stdin", "stdout", "--psm", "6"],
            input=image.getvalue(),
            stderr=subprocess.DEVNULL,
        )
        return text.lower()

    def check_busy_close(state, warning):
        perform("pane.split.right")
        block = until(
            "new pane focused",
            lambda: b if (b := view()["focused_block_id"]) != base_block else None,
        )
        rex(
            "send",
            "-s",
            session,
            "-b",
            block,
            f"printf '\\033]7501;state={state}\\007'; sleep 30\n",
        )
        width = window.get_geometry().width
        until(
            f"pane header shows {state}",
            lambda: any(
                word == state for word, _, _ in words((width // 2, 42, width, 80))
            ),
        )

        def busy_prompt():
            assert block in live_blocks(), f"{state} pane closed without confirmation"
            return warning in close_prompt_text()

        key("Super_L", "w")
        until(f"close warning for {state} pane", busy_prompt)
        key("Escape")
        until("Escape dismisses the pane warning", lambda: not busy_prompt())
        assert view()["focused_block_id"] == block
        key("Super_L", "w")
        until("canceled close leaves the program busy", busy_prompt)
        key("Tab")
        key("Return")
        until(
            f"confirmed close removes only the {state} pane",
            lambda: live_blocks() == {base_block}
            and view()["focused_block_id"] == base_block,
        )

    original = view()
    base, base_block = original["window_id"], original["focused_block_id"]
    check_busy_close("working", b"still working")
    check_busy_close("blocked", b"waiting on a response")

    def foreground_tab():
        busy_tab, _, block = split_tab("Foreground")
        rex("send", "-s", session, "-b", block, "tail -f /dev/null\n")

        def tail_running():
            result = json.loads(
                rex("block", "call", "-s", session, "-b", block, "process")
            )
            return (result.get("foreground") or {}).get("name") == "tail"

        until("foreground tail process", tail_running)
        sleep(0.6)
        return busy_tab, block

    busy_tab, busy_block = foreground_tab()

    def foreground_prompt():
        assert busy_block in live_blocks(), "tail closed without confirmation"
        return b"running" in close_prompt_text()

    key("Super_L", "w")
    until("foreground pane warning", foreground_prompt)
    key("Escape")
    until("cancel pane close", lambda: not foreground_prompt())
    settings_click(display, *buttons(2)[1])
    until("foreground tab warning", foreground_prompt)
    key("Up")
    key("space")
    key("Up")
    key("Return")
    until(
        "confirmed tab close removes the foreground command and sibling",
        lambda: busy_tab not in order() and live_blocks() == {base_block},
    )

    busy_tab, busy_block = foreground_tab()
    key("Super_L", "w")
    until(
        "tab opt-out also applies to busy panes",
        lambda: busy_block not in live_blocks(),
    )
    settings_click(display, *buttons(2)[1])
    until("close remaining shell", lambda: order() == [base])
    perform("client.setting.interface.confirm_close.panes", value=True)

    rex("window", "rename", "-s", session, base, "One")
    background, bg_left, bg_right = split_tab("Two")
    active, active_left, active_right = split_tab("Three")
    all_blocks = {base_block, bg_left, bg_right, active_left, active_right}
    assert live_blocks() == all_blocks
    positions = buttons(3)

    from Xlib.ext import xtest
    from Xlib.error import BadWindow

    pid_atom = display.intern_atom("_NET_WM_PID")
    pid = window.get_full_property(pid_atom, X.AnyPropertyType).value[0]

    def extra_window():
        for candidate in display.screen().root.query_tree().children:
            if candidate == window:
                continue
            try:
                owner = candidate.get_full_property(pid_atom, X.AnyPropertyType)
                if (
                    owner
                    and owner.value[0] == pid
                    and candidate.get_attributes().map_state == X.IsViewable
                ):
                    return candidate
            except BadWindow:
                pass

    def drag_away(cancel=False):
        x, y = positions[1]
        xtest.fake_input(display, X.MotionNotify, x=x - 30, y=y)
        xtest.fake_input(display, X.ButtonPress, 1)
        display.sync()
        xtest.fake_input(display, X.MotionNotify, x=x - 30, y=y + 62)
        xtest.fake_input(display, X.MotionNotify, x=998, y=160)
        display.sync()
        if cancel:
            key("Escape")
        xtest.fake_input(display, X.ButtonRelease, 1)
        display.sync()

    tearoff_marker = (202, 73, 113)
    paint(bg_left, tearoff_marker)
    paint(bg_right, tearoff_marker)
    drag_away(cancel=True)
    assert live_blocks() == all_blocks and extra_window() is None
    drag_away()
    torn = until("drag out opens a second workspace window", extra_window)
    torn.configure(stack_mode=X.Above, x=0, y=0)
    display.sync()
    until(
        "detached window shows the dragged background tab",
        lambda: painted(tearoff_marker, 0) or painted(tearoff_marker, 465),
    )
    assert live_blocks() == all_blocks and order() == [base, background, active]
    window.configure(stack_mode=X.Above)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()

    alternate = json.loads(rex("new", "Group destination", "--json"))["session_id"]
    before, _, after = ((x - 28, y) for x, y in buttons(3))
    settings_click(display, *after)
    until("range anchor is active", lambda: view()["window_id"] == active)

    def tab_menu_words():
        return {
            word.rstrip(".…")
            for word, x, y in settings_words(window, display)
            if after[0] < x < after[0] + 175 and after[1] < y < after[1] + 200
        }

    settings_click(display, *after, button=3)
    until(
        "plain tab menu can move to another session",
        lambda: "session" in tab_menu_words(),
    )
    key("Escape")
    shift = display.keysym_to_keycode(XK.string_to_keysym("Shift_L"))
    xtest.fake_input(display, X.KeyPress, shift)
    try:
        settings_click(display, *before)
    finally:
        xtest.fake_input(display, X.KeyRelease, shift)
        display.sync()
    settings_click(display, *after, button=3)
    choices = until(
        "group menu includes group operations",
        lambda: words if "tabs" in (words := tab_menu_words()) else None,
    )
    assert "session" not in choices, choices
    key("Escape")
    key("Escape")
    rex("kill", alternate)

    x, y = buttons(3)[1]
    settings_click(display, x - 28, y)
    until(
        "the parent's detached tab brings the detached window into focus",
        lambda: display.get_input_focus().focus == torn,
    )
    assert extra_window() == torn
    dismiss_window(torn)
    until("closing the detached window returns the tab", lambda: extra_window() is None)
    window.configure(stack_mode=X.Above)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    positions = buttons(3)
    for char in "afterrestore":
        key(char)
    until(
        "typing reaches the original tab after closing the detached window",
        lambda: "afterrestore"
        in rex("capture", "--trim", "-s", session, "-b", active_right),
    )
    key("Control_L", "u")
    print("PASS tab drag detaches the exact running tab and Escape cancels", flush=True)

    # Wait for the observer's toolbar as well as the active tab. The original
    # window can already show the terminal marker while the observer is mapping.
    perform("client.setting.interface.active_panes.fade", value="off")
    marker = (109, 61, 151)
    paint(active_left, marker)
    paint(active_right, marker)
    observer, observer_window = workspace("--session", session, "--read-only")
    observer_window.configure(stack_mode=X.Above)
    display.sync()
    until(
        "observer showing the third tab without close buttons",
        lambda: (painted(marker, 0) or painted(marker, 465))
        and not tab_close_points(observer_window, display),
    )
    settings_click(display, *positions[1])
    assert live_blocks() == all_blocks and order() == [base, background, active]
    close_window(observer, observer_window)
    window.configure(stack_mode=X.Above)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()

    settings_click(display, *buttons(3)[1])
    until(
        "background tab and both shells closed",
        lambda: order() == [base, active]
        and live_blocks() == {base_block, active_left, active_right},
    )
    assert view()["focused_block_id"] == active_right
    for char in "stillactive":
        key(char)
    try:
        until(
            "typing still reaches the active shell",
            lambda: "stillactive"
            in rex("capture", "--trim", "-s", session, "-b", active_right),
        )
    except AssertionError as error:
        captures = {
            bid: rex("capture", "--trim", "-s", session, "-b", bid)
            for bid in (base_block, active_left, active_right)
        }
        raise AssertionError(
            (str(error), display.get_input_focus().focus, window, captures)
        ) from error

    settings_click(display, *buttons(2)[1])
    until(
        "active tab and both shells closed",
        lambda: order() == [base] and live_blocks() == {base_block},
    )
    assert view()["focused_block_id"] == base_block

    sidebar_tab, _, _ = split_tab("Side")
    perform("client.tab_style.toggle")
    # The overflow session's close buttons would also be visible in the sidebar.
    perform("session.collapse_others")
    last_points = []
    unchanged_since = monotonic()

    def settled_sidebar():
        nonlocal last_points, unchanged_since
        points = tab_close_points(window, display, sidebar=True)
        if points != last_points:
            last_points = points
            unchanged_since = monotonic()
        if len(points) == 2 and monotonic() - unchanged_since >= 0.18:
            return points

    # The close targets move while the sidebar width animates.
    settings_click(display, *until("settled sidebar close buttons", settled_sidebar)[1])
    until(
        "sidebar tab and both shells closed",
        lambda: sidebar_tab not in order() and live_blocks() == {base_block},
    )
    perform("client.sidebar.toggle")
    perform("client.tab_style.toggle")

    unread_tab, _, unread_pane = split_tab("Unread")
    unread_marker = (75, 101, 157)
    paint(unread_pane, unread_marker)
    until(
        "unread case has a live pane before switching",
        lambda: painted(unread_marker, 465),
    )
    perform("client.tab.previous")
    until("first tab is visible again", lambda: view()["window_id"] == base)
    rex("send", "-s", session, "-b", unread_pane, "printf 'background output\\n'\n")
    until(
        "ordinary shell output in the background tab",
        lambda: "background output"
        in rex("capture", "--trim", "-s", session, "-b", unread_pane),
    )

    def unseen_prompt():
        assert unread_tab in order(), "background tab closed without confirmation"
        return b"has unseen terminal output" in close_prompt_text()

    close_point = buttons(2)[1]
    settings_click(display, *close_point)
    until("unseen-output warning", unseen_prompt)
    key("Escape")
    until("cancel dismisses the warning", lambda: not unseen_prompt())
    assert unread_tab in order() and unread_pane in live_blocks()
    settings_click(display, *close_point)
    until("unseen output remains unread after cancelling close", unseen_prompt)
    key("Tab")
    key("Return")
    until(
        "confirmed close removes the background tab and its panes",
        lambda: order() == [base] and live_blocks() == {base_block},
    )

    landing = json.loads(rex("new", "Landing", "--json", "--", "/bin/sh"))["session_id"]
    moving_tab, moving_pane, sibling = split_tab("Transfer")
    rex("send", "-s", session, "-b", moving_pane, "live_identity=$$\n")
    perform("client.tab.move_to_new_window")
    torn = until("transfer source is detached", extra_window)
    torn.configure(x=0, y=0, stack_mode=X.Above)
    torn.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    transfer_marker = (55, 109, 147)
    paint(moving_pane, transfer_marker)
    until("detached source pane is ready", lambda: painted(transfer_marker, 0))

    def menu_word(word):
        return next(
            (
                (x, y)
                for text, x, y in settings_words(torn, display)
                if text.rstrip(".…") == word
            ),
            None,
        )

    def landing_view():
        return json.loads(rex("api", "call", "-s", landing, "session.view"))

    landing_tab = landing_view()["active_window_id"]
    destination = json.loads(
        rex(
            "api",
            "call",
            "-s",
            landing,
            "session.new_window",
            json.dumps(
                {
                    "window_label": "Destination",
                    "focus": False,
                    "layout": {"block": {"flavor": "com.superlogical.terminal.shell"}},
                }
            ),
        )
    )["window_id"]
    # Switch the detached window to another session and back via its sidebar.
    # Confirm actual input routing, even when the original window is still open.
    settings_click(display, 18, 20)

    def click_sidebar(label):
        def row():
            assert extra_window() == torn
            return next(
                (
                    (x, y)
                    for word, x, y in settings_words(torn, display)
                    if word.startswith(label[:4]) and x < 160 and y > 42
                ),
                None,
            )

        settings_click(display, *until(f"detached sidebar shows {label}", row))

    click_sidebar("destination")
    target_block = next(
        w["focused_block_id"]
        for w in landing_view()["windows"]
        if w["window_id"] == destination
    )
    until(
        "other session in detached tab bar",
        lambda: any(
            word == "destination" and y < 42
            for word, _, y in settings_words(torn, display)
        ),
    )
    for char in "localswitch":
        key(char)
    until(
        "typing in the detached window reaches the selected session",
        lambda: "localswitch"
        in rex("capture", "--trim", "-s", landing, "-b", target_block),
    )
    key("Control_L", "u")
    click_sidebar("transfer")
    until(
        "detached split selected again",
        lambda: any(
            word == "transfer" and y < 42
            for word, _, y in settings_words(torn, display)
        ),
    )
    settings_click(display, 18, 20)
    until("returned to the detached split", lambda: painted(transfer_marker, 0))
    print(
        "PASS detached sidebar switches sessions and returns to the split", flush=True
    )
    perform("session.select", session_id=landing)

    def sidebar_rows():
        return bool(tab_close_points(window, display, sidebar=True))

    window.configure(stack_mode=X.Above)
    # The global toolbar toggle would move the drag source in the detached window.
    rex("-C", client, "do", "-s", landing, "session.collapse_others")
    until("sidebar tab rows in the original window", sidebar_rows)
    top_target = until(
        "destination tab in the top bar",
        lambda: next(
            (
                (round(x), round(y))
                for word, x, y in settings_words(window, display)
                if word == "destination" and y < 42
            ),
            None,
        ),
    )
    torn.configure(x=500, y=140, width=520, height=375, stack_mode=X.Above)
    torn.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    sleep(0.35)

    def drag_pane(end, stops, *, escape=False):
        def send(event, detail, point):
            xtest.fake_input(display, event, detail, x=point[0], y=point[1])
            display.sync()
            sleep(0.07)

        for event, detail, point in [
            (X.MotionNotify, 0, (590, 205)),
            (X.ButtonPress, 1, (590, 205)),
            (X.MotionNotify, 0, (575, 220)),
            (X.MotionNotify, 0, (480, 232)),
        ]:
            send(event, detail, point)
        try:
            for point, description, check in stops:
                send(X.MotionNotify, 0, point)
                offset = 0

                def hovered(check=check, point=point):
                    nonlocal offset
                    if check():
                        return True
                    offset = 1 - offset
                    send(X.MotionNotify, 0, (point[0] + offset, point[1]))
                    return False

                until(description, hovered)
            if escape:
                key("Escape")
            send(X.MotionNotify, 0, end)
        finally:
            send(X.ButtonRelease, 1, end)

    open_top_tab = (
        top_target,
        "hovering the top tab switches the original window while the pane is held",
        lambda: landing_view()["active_window_id"] == destination,
    )
    drag_pane((245, 300), (open_top_tab,), escape=True)
    assert moving_pane in live_blocks()
    rex(
        "api",
        "call",
        "-s",
        landing,
        "session.focus_window",
        json.dumps({"window_id": landing_tab}),
    )
    window.configure(stack_mode=X.Above)
    settings_click(display, 18, 20)
    until("sidebar starts closed on the next drag", lambda: not sidebar_rows())
    torn.configure(stack_mode=X.Above)
    torn.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    drag_pane(
        (245, 300),
        (
            ((18, 20), "hovering the sidebar button opens Sessions", sidebar_rows),
            open_top_tab,
        ),
    )

    def moved_to_destination():
        tab = next(
            w for w in landing_view()["windows"] if w["window_id"] == destination
        )
        return (
            tab["layers"][0]["layout"]
            .get("split", {})
            .get("before", {})
            .get("block_id")
            == moving_pane
        )

    until(
        "dragging a pane from the detached window splits the main window on the left",
        moved_to_destination,
    )
    assert sibling in live_blocks()
    assert moving_pane not in live_blocks()
    assert extra_window() == torn
    rex(
        "send",
        "-s",
        landing,
        "-b",
        moving_pane,
        'test "$live_identity" = "$$" && printf \'%s%s\\n\' LIVE_ SHELL\n',
    )
    until(
        "the destination has the same live PTY",
        lambda: "LIVE_SHELL"
        in rex("capture", "--trim", "-s", landing, "-b", moving_pane),
    )
    print(
        "PASS X11 detached pane drag opens the sidebar and switches top tabs",
        flush=True,
    )
    rex(
        "-C",
        client,
        "do",
        "-s",
        landing,
        "session.select",
        "--args",
        json.dumps({"session_id": session}),
    )
    if sidebar_rows():
        settings_click(display, 18, 20)
    torn.configure(x=0, y=0, stack_mode=X.Above)
    torn.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    x, y = until(
        "detached tab button visible",
        lambda: next((p for p in tab_close_points(torn, display) if p[0] < 560), None),
    )
    settings_click(display, x - 34, y, button=3)
    settings_click(
        display, *until("detached tab offers transfer", lambda: menu_word("session"))
    )
    for char in "landing":
        key(char)
    until(
        "tab destination picker lists the other session", lambda: menu_word("landing")
    )
    key("Return")
    until(
        "moving the detached tab returns it to the destination session",
        lambda: any(tab["window_id"] == moving_tab for tab in landing_view()["windows"])
        and extra_window() is None,
    )
    assert live_blocks() == {base_block}
    window.configure(stack_mode=X.Above)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    print(
        "PASS detached tabs activate, and detached panes and tabs move across sessions"
    )

    def final_tab_button():
        # The window close control can be visible while the tab strip is still rebuilding.
        # The sole tab sits near the session selector, to the left of the window controls.
        points = [
            point for point in tab_close_points(window, display) if point[0] < 560
        ]
        return points[0] if len(points) == 1 else None

    settings_click(
        display, *until("last tab's close button in the top strip", final_tab_button)
    )
    until(
        "last tab and shell closed",
        lambda: not rex("window", "ls", "-s", session, "-q").strip()
        and not live_blocks(),
    )
    print(
        "PASS native tab close on background, active, sidebar and final tabs, and read-only toolbar"
    )
