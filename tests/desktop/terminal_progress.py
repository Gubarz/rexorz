"""Exercise OSC 9;4 through live PTYs and inspect the desktop's progress bars."""

import os

from PIL import ImageGrab


def check_terminal_progress(rex, perform, session, view, size, key, until):
    accent = bytes.fromhex("4a90c9")
    error = bytes.fromhex("e26a6a")
    pause = bytes.fromhex("d4b25e")
    tabs = (0, 10, 930, 42)
    header = (0, 70, 930, 92)
    hidden_header = (0, 42, 930, 58)
    vertical_tabs = (0, 40, 220, 218)

    def report(block, value):
        rex("send", "-s", session, "-b", block, f"printf '\\033]9;4;{value}\\007'\n")

    def run(area, color):
        image = ImageGrab.grab(area, xdisplay=os.environ["DISPLAY"]).convert("RGB")
        data = image.tobytes()
        width = image.width * 3
        needle = color * 12
        best = (0, 0)
        for i in range(0, len(data), width):
            row = data[i : i + width]
            left = row.find(needle)
            if left == -1 or left % 3:
                continue
            right = left + len(needle)
            while row[right : right + 3] == color:
                right += 3
            best = max(best, ((right - left) // 3, area[0] + left // 3))
        return best

    first_tab = view()
    first = first_tab["focused_block_id"]
    until("first terminal attached", lambda: size(first).get("owner"))
    perform("client.theme.change", theme="abyssal-trench")
    report(first, "1;60")
    until(
        "60 percent progress in pane header and horizontal tab",
        lambda: 450 < run(header, accent)[0] < 650 and run(tabs, accent)[0] >= 30,
    )

    perform("client.tab.new")
    second_tab = until(
        "second tab selected",
        lambda: (
            tab if (tab := view())["window_id"] != first_tab["window_id"] else None
        ),
    )
    second = second_tab["focused_block_id"]
    until("second terminal attached", lambda: size(second).get("owner"))
    until("first terminal is in the background", lambda: not size(first).get("owner"))
    report(first, "2;40")
    until("background tab turns red", lambda: run(tabs, error)[0] >= 25)
    assert run(header, error)[0] == 0
    report(first, "0")
    until("background tab clears", lambda: run(tabs, error)[0] == 0)

    key("Super_L", "1")
    until(
        "first tab selected again",
        lambda: view()["window_id"] == first_tab["window_id"],
    )
    report(first, "3")

    def animated_segment():
        segment = run(header, accent)
        if segment[0] > 45 and run(tabs, accent)[0] >= 15:
            return segment

    _, start = until("indeterminate segments in pane and tab", animated_segment)
    until(
        "indeterminate segment moves",
        lambda: run(header, accent)[0] > 45
        and abs(run(header, accent)[1] - start) > 25,
    )

    perform("client.setting.interface.panes.headers", value="never")
    perform("client.sidebar.toggle")
    report(first, "4;70")
    until(
        "paused progress at the pane's top edge and in the vertical tab",
        lambda: run(hidden_header, pause)[0] > 300
        and run(vertical_tabs, pause)[0] > 35,
    )
    report(first, "0")
    until(
        "pane overlay and vertical tab clear",
        lambda: run(hidden_header, pause)[0] == run(vertical_tabs, pause)[0] == 0,
    )
