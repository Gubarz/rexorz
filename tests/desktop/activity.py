"""Exercise Linux activity commands against real Rex server status and notification events.

Run using python3 tests/desktop/workspace.py target/release/rexorz --activity.
Rexorz delivers to a private freedesktop notification service.
Only the sound playback command is intercepted.
"""

import base64
import json
import os
import shlex
import subprocess
import sys
import time
from pathlib import Path
from PIL import ImageGrab
from Xlib import X


def install_recorders(root, env, launch, until):
    tools = root / "recorders"
    tools.mkdir()
    script = tools / "canberra-gtk-play"
    script.write_text(
        f"#!{sys.executable}\nimport json,sys,os\nfrom pathlib import Path\n"
        "root=Path(os.environ['HOME'])\n"
        "with (root / 'activity-events').open('a') as log:\n"
        " print(json.dumps([Path(sys.argv[0]).name,*sys.argv[1:]]),file=log)\n"
    )
    script.chmod(0o755)
    env["PATH"] = str(tools) + os.pathsep + env["PATH"]
    service = launch([sys.executable, "-B", __file__, "--notifications", str(root)])

    def ready():
        if service.poll() is not None:
            raise AssertionError(
                "private notification service exited before connecting"
            )
        return (root / "notification-service-ready").exists()

    until("private freedesktop notification service", ready)


def notifications(root):
    import dbus
    import dbus.service
    from dbus.mainloop.glib import DBusGMainLoop
    from gi.repository import GLib

    DBusGMainLoop(set_as_default=True)
    interface = "org.freedesktop.Notifications"
    name = dbus.service.BusName(interface, dbus.SessionBus(), do_not_queue=True)

    class Service(dbus.service.Object):
        serial = 0

        @dbus.service.method(interface, out_signature="ssss")
        def GetServerInformation(self):
            return ("Rex test desktop", "Rex test", "1", "1.2")

        @dbus.service.method(interface, out_signature="as")
        def GetCapabilities(self):
            return ["actions", "body"]

        @dbus.service.signal(interface, signature="us")
        def ActionInvoked(self, notification, action):
            pass

        @dbus.service.signal(interface, signature="uu")
        def NotificationClosed(self, notification, reason):
            pass

        @dbus.service.method(interface, in_signature="u")
        def CloseNotification(self, notification):
            with (root / "activity-events").open("a") as log:
                print(json.dumps(["closed", int(notification)]), file=log)
            self.NotificationClosed(notification, 3)

        @dbus.service.method(interface, in_signature="susssasa{sv}i", out_signature="u")
        def Notify(self, app, replaces, icon, summary, body, actions, hints, expiry):
            self.serial += 1
            notification = int(replaces) or self.serial
            test_note = summary == "Rexorz test notification"
            assert app == "Rexorz"
            assert list(actions) == ([] if test_note else ["default", "Open Tab"])
            with (root / "activity-events").open("a") as log:
                print(json.dumps(["notification", str(summary), str(body)]), file=log)
                print(
                    json.dumps(
                        [
                            "delivery",
                            str(body),
                            notification,
                            int(replaces),
                            int(hints["urgency"]),
                        ]
                    ),
                    file=log,
                )

            def dismiss():
                if (
                    summary == "OpenAfterWindowClosed"
                    and not (root / "click-held-alert").exists()
                ):
                    return True
                if summary in ("OpenFromAlert", "OpenAfterWindowClosed"):
                    self.ActionInvoked(notification, "default")
                self.NotificationClosed(notification, 2)
                return False

            if not any(
                marker in body
                for marker in (
                    "BackgroundReview",
                    "UpdatedReview",
                    "UnrelatedTabReview",
                    "ForegroundOtherTab",
                )
            ):
                GLib.timeout_add(75, dismiss)
            return notification

    service = Service(name, "/org/freedesktop/Notifications")
    (root / "notification-service-ready").touch()
    GLib.MainLoop().run()
    service.remove_from_connection()


def check_activity(
    root, rex, perform, client, session, view, window, x, key, until, read_clipboard
):
    # Observe the real launcher D-Bus protocol independently of the X11 title fallback.
    with (root / "badge-signals").open("wb") as log:
        monitor = subprocess.Popen(
            [
                "dbus-monitor",
                "--session",
                "type='signal',interface='com.canonical.Unity.LauncherEntry',member='Update'",
            ],
            stdout=log,
        )
        try:
            return _exercise(
                root,
                rex,
                perform,
                client,
                session,
                view,
                window,
                x,
                key,
                until,
                read_clipboard,
            )
        finally:
            monitor.terminate()
            monitor.wait(timeout=3)


def _exercise(
    root, rex, perform, client, session, view, window, x, key, until, read_clipboard
):
    first = view()["focused_block_id"]
    second_session = json.loads(rex("new", "--json"))["session_id"]
    second_view = json.loads(rex("api", "call", "-s", second_session, "session.view"))
    second = second_view["windows"][0]["focused_block_id"]
    path = root / "activity-events"

    def events(program):
        if not path.exists():
            return []
        return [
            row
            for row in (json.loads(line) for line in path.read_text().splitlines())
            if row[0] == program
        ]

    def send(sid, block, code, delay=False):
        suffix = "; sleep 0.5" if delay else ""
        rex("send", "-s", sid, "-b", block, f"printf {shlex.quote(code)}{suffix}\n")

    def report(sid, block, state, msg, progress=None):
        encoded = base64.b64encode(msg.encode()).decode()
        percentage = "" if progress is None else f":progress={progress}"
        send(
            sid,
            block,
            f"\\033]7501;state={state}:msg={encoded}{percentage}\\007",
            state in ("working", "blocked"),
        )

        def confirmed():
            data = rex(
                "api",
                "call",
                "-s",
                sid,
                "com.superlogical.terminal.program_status",
                json.dumps({"block_id": block, "args": {}}),
            )
            return next(
                (r for r in json.loads(data)["records"] or [] if r.get("msg") == msg),
                None,
            )

        return until(msg, confirmed)

    def option(name, value):
        perform("client.setting.notifications." + name, value=value)

    def center():
        return ImageGrab.grab(
            (15, 80, 150, 350), xdisplay=os.environ["DISPLAY"]
        ).tobytes()

    def title():
        prop = window.get_full_property(
            x.intern_atom("_NET_WM_NAME"), X.AnyPropertyType
        )
        return prop.value.decode() if prop else ""

    def native_contains(name):
        return any(any(name in part for part in e[1:]) for e in events("notification"))

    def delivery(marker):
        return until(
            marker,
            lambda: next((row for row in events("delivery") if marker in row[1]), None),
        )

    # Collapse/expand change actual contents of the session list.
    closed = center()
    perform("session.expand")
    until("session sidebar opened", lambda: center() != closed)
    time.sleep(0.2)
    expanded = center()
    perform("session.collapse")
    until("collapsed session contents", lambda: center() != expanded)
    perform("session.expand")
    perform("session.collapse_others")
    perform("client.sidebar.activity.by_priority")
    perform("client.sidebar.activity.by_session")
    perform("pane.view_activity")
    perform("client.sidebar.activity.toggle")
    perform("client.sidebar.filter.focus")
    key("Escape")
    perform("client.tab.unread")

    for name in (
        "tab_activity",
        "idle_in_activity",
        "system_notifications",
        "dock_badge",
        "sounds",
        "status_working",
        "status_blocked",
        "status_error",
        "status_done",
    ):
        option("activity." + name, True)
    option("activity.sound_volume", 50)
    option("overview.position", "top-right")
    option("macos.terminal_notifications", True)

    # Trigger a short floating validation notice and inspect its two positions.
    def region(box):
        return (
            ImageGrab.grab(box, xdisplay=os.environ["DISPLAY"]).convert("RGB").tobytes()
        )

    upper = (640, 0, 925, 65)
    lower = (640, 548, 925, 608)
    before_upper, before_lower = region(upper), region(lower)
    config = root / "init.lua"
    config.write_text("syntax ! error")
    try:
        perform("client.config.reload")
    except subprocess.CalledProcessError:
        pass
    else:
        raise AssertionError("invalid private config accepted")
    finally:
        config.write_text("")
    until("top-right floating notice", lambda: region(upper) != before_upper)
    option("overview.position", "bottom-right")
    until(
        "notification moved to bottom-right",
        lambda: region(upper) == before_upper and region(lower) != before_lower,
    )
    perform("client.notice.dismiss")
    perform("client.config.reload")

    # Move input focus to the private X root to exercise background notifications.
    x.screen().root.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    report(second_session, second, "blocked", "BackgroundReview")
    until(
        "desktop action contains status message",
        lambda: native_contains("BackgroundReview"),
    )
    background = delivery("BackgroundReview")
    report(second_session, second, "blocked", "UpdatedReview")
    updated = delivery("UpdatedReview")
    assert background[3:] == [0, 2], background
    assert updated[2:] == [background[2], background[2], 2], updated
    until("attention badge count", lambda: title().endswith("(1)"))
    until(
        "configured sound at half amplitude",
        lambda: any(
            "dialog-warning" in e and float(e[e.index("--volume") + 1]) < -5
            for e in events("canberra-gtk-play")
        ),
    )
    option("activity.dock_badge", False)
    until("badge cleared", lambda: not title().endswith("(1)"))

    def badge_signal():
        signals = (root / "badge-signals").read_text()
        return all(
            field in signals
            for field in (
                "application://rexorz.desktop",
                "int64 1",
                "int64 0",
                "boolean false",
            )
        )

    until("launcher badge set and cleared over the session bus", badge_signal)

    unrelated = json.loads(rex("new", "--json"))["session_id"]
    unrelated_view = json.loads(rex("api", "call", "-s", unrelated, "session.view"))
    unrelated_block = unrelated_view["windows"][0]["focused_block_id"]
    report(unrelated, unrelated_block, "done", "UnrelatedTabReview")
    unrelated_alert = delivery("UnrelatedTabReview")
    assert unrelated_alert[2] != background[2]

    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    perform("session.select", session_id=second_session)
    until(
        "viewing the tab clears its notification",
        lambda: ["closed", background[2]] in events("closed"),
    )
    report(unrelated, unrelated_block, "done", "UpdatedUnrelatedTabReview")
    assert delivery("UpdatedUnrelatedTabReview")[3] == unrelated_alert[2]
    rex("kill", unrelated)
    rex(
        "-C",
        client,
        "do",
        "-s",
        second_session,
        "session.select",
        "--args",
        json.dumps({"session_id": session}),
    )
    until(
        "original pane selected again",
        lambda: perform("pane.copy_id") is not None and read_clipboard(x) == first,
    )
    assert events("closed").count(["closed", background[2]]) == 1
    x.screen().root.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()

    perform("client.tab.mute")
    report(session, first, "error", "MutedError")
    send(second_session, second, "\\033]777;notify;Sync1;Read marker\\007")
    until(
        "terminal notification from another session", lambda: native_contains("Sync1")
    )
    assert not native_contains("MutedError")
    perform("client.tab.mute")
    report(session, first, "done", "UnmutedDone")
    until("tab unmuted", lambda: native_contains("UnmutedDone"))
    assert delivery("UnmutedDone")[-1] == 1
    option("activity.status_error", False)
    report(second_session, second, "error", "SuppressedError")
    send(second_session, second, "\\033]9;Sync2\\007")
    until("OSC 9 reaches the native desktop", lambda: native_contains("Sync2"))
    assert not native_contains("SuppressedError")

    option("macos.terminal_notifications", False)
    send(second_session, second, "\\033]9;HiddenTerminal\\007")
    report(second_session, second, "working", "Sync3")
    until("working status reaches native desktop", lambda: native_contains("Sync3"))
    assert not native_contains("HiddenTerminal")
    assert view()["focused_block_id"] == first

    # A per-status selector can turn off one delivery channel while preserving others.
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    perform("client.setting.notifications.activity.status_blocked")
    for _ in range(4):
        key("Down")
    key("Return")
    prefs = root / "rexorz" / "preferences.json"
    until(
        "per-status sound preference",
        lambda: json.loads(prefs.read_text())
        .get("activity_channels", {})
        .get("client.setting.notifications.activity.status_blocked", {})
        .get("sound")
        is False,
    )
    key("Escape")
    x.screen().root.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    prior = len(events("canberra-gtk-play"))
    report(second_session, second, "blocked", "SilentReview")
    until(
        "other blocked channels remain enabled", lambda: native_contains("SilentReview")
    )
    assert len(events("canberra-gtk-play")) == prior

    # Two windows subscribe to the same server on separately numbered streams.
    # Deliberately repeat identical text: each actual emission deserves one alert.
    option("macos.terminal_notifications", True)
    perform("client.window.new")

    def second_client():
        clients = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))
        return next(
            (
                c["client_id"]
                for c in clients["clients"] or []
                if c["client_id"] != client and c.get("connection_state") != "lost"
            ),
            None,
        )

    other = until("second notification observer", second_client)

    def ready():
        try:
            rex("-C", other, "do", "-s", session, "pane.copy_id")
            return read_clipboard(x) == first
        except subprocess.CalledProcessError:
            return False

    until("second observer ready", ready)
    send(second_session, second, "\\033]9;RepeatedMultiwindowAlert\\007" * 2)
    send(second_session, second, "\\033]9;EndMultiwindowAlerts\\007")
    until(
        "both repeated alerts delivered",
        lambda: sum("RepeatedMultiwindowAlert" in row for row in events("notification"))
        >= 2
        and native_contains("EndMultiwindowAlerts"),
    )
    time.sleep(0.25)
    repeated = sum("RepeatedMultiwindowAlert" in row for row in events("notification"))
    assert repeated == 2, f"two terminal emissions produced {repeated} desktop alerts"
    repeated_notes = [
        row for row in events("delivery") if "RepeatedMultiwindowAlert" in row[1]
    ]
    assert len({row[2] for row in repeated_notes}) == 2
    assert all(row[3:] == [0, 1] for row in repeated_notes)
    rex("-C", other, "do", "-s", session, "client.window.close")
    until("second observer closed", lambda: second_client() is None)

    # The notification action focuses the reported server session, tab and pane.
    option("macos.terminal_notifications", True)
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    report(second_session, second, "blocked", "ForegroundOtherTab")
    focus_note = delivery("ForegroundOtherTab")
    send(second_session, second, "\\033]777;notify;OpenFromAlert;Select this pane\\007")

    def selected(sid, block):
        try:
            rex("-C", client, "do", "-s", sid, "pane.copy_id")
        except subprocess.CalledProcessError:
            return False
        return read_clipboard(x) == block

    until(
        "notification click selected originating pane",
        lambda: selected(second_session, second),
    )
    until(
        "opening the tab closes its earlier activity alert",
        lambda: ["closed", focus_note[2]] in events("closed"),
    )

    # Filter across session labels and choose a tab through the real GPUI text field.
    rex(
        "api",
        "call",
        "-s",
        session,
        "session.set_label",
        json.dumps({"label": "NeedleSession"}),
    )
    window.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    rex("-C", client, "do", "-s", second_session, "client.sidebar.filter.focus")
    for char in "needle":
        key(char)
    key("Return")
    until("filter picked a tab in another session", lambda: selected(session, first))

    # The source is an actual OSC status in a real terminal. Inspect the tab separately
    # from the terminal grid and session sidebar so its text cannot appear in the sample.
    tab_bar = (175, 2, 620, 39)
    report(session, first, "done", "Review complete")
    option("activity.tab_activity", False)
    time.sleep(0.18)
    unmarked = region(tab_bar)
    option("activity.tab_activity", True)
    until("status indicator appeared on the tab", lambda: region(tab_bar) != unmarked)
    report(session, first, "working", "Compiling", 0)
    time.sleep(0.12)
    empty_pie = region(tab_bar)
    report(session, first, "working", "Compiling further", 75)
    until("working progress fills the tab pie", lambda: region(tab_bar) != empty_pie)
    from prior_settings import settings_words

    option("activity.animate_blocked_tabs", False)
    report(session, first, "blocked", "Sign in")
    until(
        "blocked message still appears with animation disabled",
        lambda: any(
            word == "sign" and 175 < column < 620 and y < 39
            for word, column, y in settings_words(window, x)
        ),
    )
    report(session, first, "blocked", "Review the deployment")
    until(
        "new attention message appeared on the tab",
        lambda: any(
            word.startswith("review") and 175 < column < 620 and y < 39
            for word, column, y in settings_words(window, x)
        ),
    )

    idle = report(session, first, "idle", "WaitingForReview")

    def already_seen():
        ledger = json.loads(prefs.read_text()).get("seen_activity", {})
        return ledger.get(first + ":" + (idle.get("id") or "")) == idle["updated_at"]

    until("persisted seen revision for active pane", already_seen)
    perform("pane.view_activity")
    option("activity.idle_in_activity", True)
    time.sleep(0.18)
    showing_idle = center()
    option("activity.idle_in_activity", False)
    until("seen idle record hidden", lambda: center() != showing_idle)
    option("activity.idle_in_activity", True)
    until("seen idle record restored", lambda: center() == showing_idle)

    report(second_session, second, "done", "SecondSessionDone")
    perform("client.sidebar.activity.by_priority")
    time.sleep(0.18)
    priorities = center()
    perform("client.sidebar.activity.by_session")
    until("session names replace status headings", lambda: center() != priorities)
    assert json.loads(prefs.read_text())["activity_by_priority"] is False
    perform("client.tab.mute")
    return second_session, first, center()


def check_reopened(root, rex, client, session, previous, x, until):
    """Start on the other session so idle activity in the first cannot be marked seen again."""
    second, first_block, expected = previous

    def action(name, **args):
        rex("-C", client, "do", "-s", second, name, "--args", json.dumps(args))

    def panel():
        return ImageGrab.grab(
            (15, 80, 150, 350), xdisplay=os.environ["DISPLAY"]
        ).tobytes()

    action("client.sidebar.activity.toggle")
    until("session grouping restored on relaunch", lambda: panel() == expected)
    action("client.setting.notifications.activity.idle_in_activity", value=False)
    until(
        "previously seen idle row stays seen across restart",
        lambda: panel() != expected,
    )
    action("client.setting.notifications.activity.idle_in_activity", value=True)
    until("restored idle row", lambda: panel() == expected)

    x.screen().root.set_input_focus(X.RevertToParent, X.CurrentTime)
    x.sync()
    rex(
        "send",
        "-s",
        session,
        "-b",
        first_block,
        "printf '\\033]9;MutedAfterRestart\\007'\n",
    )
    rex("send", "-s", second, "printf '\\033]9;OtherSessionAfterRestart\\007'\n")
    events = root / "activity-events"
    until(
        "unmuted session still delivers",
        lambda: "OtherSessionAfterRestart" in events.read_text(),
    )
    assert "MutedAfterRestart" not in events.read_text()


def check_alert_after_close(root, rex, client, session, x, until, read_clipboard):
    def clients():
        clients = json.loads(rex("api", "call", "client.list", '{"kinds":["app"]}'))
        return {
            row["client_id"]
            for row in clients["clients"]
            if row.get("connection_state") != "lost"
        }

    def copy_block(observer, block):
        try:
            rex("-C", observer, "do", "pane.copy_id")
            return read_clipboard(x) == block
        except subprocess.CalledProcessError:
            return False

    def first_block(sid):
        return json.loads(rex("api", "call", "-s", sid, "session.view"))["windows"][0][
            "focused_block_id"
        ]

    initial_block = first_block(session)
    target_session = json.loads(rex("new", "--json"))["session_id"]
    target_block = first_block(target_session)
    rex("-C", client, "do", "-s", session, "client.window.new")
    other = until(
        "second workspace for notification click",
        lambda: next(iter(clients() - {client}), None),
    )
    until(
        "second workspace showing original session",
        lambda: copy_block(other, initial_block),
    )
    rex(
        "send",
        "-s",
        target_session,
        "printf '\\033]777;notify;OpenAfterWindowClosed;Target pane\\007'\n",
    )
    until(
        "held desktop alert",
        lambda: "OpenAfterWindowClosed" in (root / "activity-events").read_text(),
    )
    rex("-C", client, "do", "-s", session, "client.window.close")
    until("originating workspace closed", lambda: clients() == {other})
    (root / "click-held-alert").touch()
    until(
        "alert opened target in surviving workspace",
        lambda: copy_block(other, target_block),
    )
    rex("-C", other, "do", "-s", target_session, "client.window.close")


if __name__ == "__main__" and sys.argv[1] == "--notifications":
    notifications(Path(sys.argv[2]))
