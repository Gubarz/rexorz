"""Verify Program Resume through the private server, Settings, and AT-SPI."""

import json
from pathlib import Path

from Xlib import X

from prior_settings import settings_words, words


FIXTURE_ARGUMENT = "private-resume-fixture-argument"
METHOD = "com.superlogical.terminal.program_resume_records"


def fixture_command(directory, name):
    script = Path(__file__).resolve().parents[1] / "fixtures" / "resume_report.py"
    return ["python3", str(script), str(directory / name), FIXTURE_ARGUMENT]


def prepare_program_resume(directory, config):
    rules = ['rex.set("resume.trust.codex", false)']
    for name in ("primary", "secondary"):
        args = ",".join(map(json.dumps, fixture_command(directory, name)))
        rules.append(f'rex.set("resume.trust.fixture_{name}", {{command={{{args}}}}})')
    config.write_text("\n".join(rules))


def check_program_resume(
    directory,
    rex,
    workspace,
    client_id,
    titled_window,
    dismiss_window,
    close_window,
    find,
    display,
    key,
    restart,
    until,
):
    import pyatspi

    revision = json.loads(rex("api", "call", "server.version"))["api_revision"]
    if revision >= 29:
        with (directory / "init.lua").open("a") as config:
            config.write(
                '\nrex.set("resume.trust.fixture_detect", {command={"sleep", "325"}, '
                f'run={{"printf", "{FIXTURE_ARGUMENT}"}}, detect=true}})\n'
                'rex.set("resume.trust.fixture_detect.dir", false)\n'
                'rex.set("resume.trust.claude.flags.--model", "refuse")\n'
            )
        rex("config", "reload")

    def fixture(name, mode):
        (directory / name).write_text(mode)
        created = json.loads(
            rex(
                "new",
                name,
                "--json",
                "--shell=none",
                "--",
                *fixture_command(directory, name),
            )
        )
        return created["session_id"], created["initial_windows"][0]["block_ids"][0]

    def resume_record(session, pane):
        reply = json.loads(
            rex(
                "api",
                "call",
                "-s",
                session,
                METHOD,
                json.dumps({"block_id": pane, "args": {}}),
            )
        )
        records = reply["records"]
        return records[0] if records else {}

    def visible(name):
        return find(lambda item: item.name == name)

    def includes(*labels):
        return find(lambda item: all(label in item.name for label in labels))

    def missing(message):
        rows = []

        def remember(item):
            if item.name or item.description:
                rows.append((item.getRoleName(), item.name, item.description))
            return False

        find(remember)
        return AssertionError((message, rows))

    if revision >= 24:
        session, pane = fixture("primary", "ready")
        before = until(
            "private Rex accepted the primary resume record",
            lambda: report
            if (report := resume_record(session, pane)).get("trusted")
            else None,
        )["owner"]["pid"]
    else:
        session = json.loads(rex("new", "Older server", "--json"))["session_id"]

    process, window = workspace("--session", session)
    client = until(
        "resume fixture workspace registered", lambda: client_id(process.pid)
    )

    def perform(name):
        rex("-C", client, "do", "-s", session, name)

    perform("client.settings")
    settings = until("Rexorz Settings window", lambda: titled_window("Rexorz Settings"))
    settings.configure(x=0, y=0, width=930, height=720, stack_mode=X.Above)
    display.sync()
    server = until("Server navigation in AT-SPI", lambda: visible("Server"))
    assert server.queryAction().doAction(0)
    until("Session Restore heading in AT-SPI", lambda: visible("Session Restore"))

    def rendered(target, terms):
        return set(terms) <= {
            word.strip(".,:")
            for word, x, _ in settings_words(target, display)
            if x > 218
        }

    until(
        "Session Restore heading rendered",
        lambda: rendered(settings, ("session", "restore")),
    )
    if revision >= 24:

        def summary_fits():
            words = settings_words(settings, display)
            for word, x, y in words:
                if word == "pane" and x > 218:
                    line = {
                        text.strip(".,:") for text, _, top in words if abs(top - y) < 7
                    }
                    if {"resume", "status", "ready", "eligible"} <= line:
                        return True
            return False

        until("Pane Resume Status and counts share one line", summary_fits)

    def button(name):
        return find(
            lambda item: item.name == name
            and item.getRole() == pyatspi.ROLE_PUSH_BUTTON
        )

    settings.configure(height=420)
    settings.set_input_focus(X.RevertToParent, X.CurrentTime)
    display.sync()
    search = until("Search Settings button", lambda: button("Search Settings"))
    assert search.queryAction().doAction(0)
    query = "resume trust rules"

    def search_entry():
        return find(
            lambda item: item.name == "Search Settings"
            and item.getRole() == pyatspi.ROLE_ENTRY
        )

    until("Settings search input focused", search_entry, error=missing)
    for letter in query:
        key("space" if letter == " " else letter)
    until(
        "resume rules search entered",
        lambda: button("Clear Settings Search"),
        error=missing,
    )

    def result():
        return button("Resume Trust Rules")

    if revision < 24:
        until(
            "API 23 requirement in Settings",
            lambda: includes("Requires Rex Server Preview 25 (API revision 24)"),
            error=missing,
        )
        assert visible("Resume Trust Rules") is None
        assert result() is None
        dismiss_window(settings)
        close_window(process, window)
        print("PASS older server shows the Preview 25 requirement", flush=True)
        return

    assert not rendered(settings, ("resume", "trust", "rules"))
    match = until("search result for locally writable API 24 server", result)
    assert match.queryAction().doAction(0)
    until(
        "Settings search scrolled Resume Trust Rules into view",
        lambda: rendered(settings, ("resume", "trust", "rules")),
    )
    print("PASS Settings search reveals the Resume Trust Rules section", flush=True)

    until(
        "initial resume status in Settings",
        lambda: includes("Pane Resume Status", "1 ready to resume"),
        error=missing,
    )
    until("Resume Trust Rules visible in AT-SPI", lambda: visible("Resume Trust Rules"))
    until(
        "local custom resume rule loaded",
        lambda: includes("fixture_primary", "Local configuration"),
    )
    until("omitted rules shown", lambda: includes("Rules not in force", "codex"))
    assert includes(FIXTURE_ARGUMENT) is None
    if revision >= 29:
        until(
            "detected rule and fixed restart command shown in Settings",
            lambda: includes(
                "fixture_detect",
                "Detects foreground program",
                "Uses fixed restart command",
                "Any directory",
            ),
            error=missing,
        )
        until(
            "refused flag override identified in the rule details",
            lambda: find(
                lambda item: "claude" in item.name
                and "1 refused" in item.name
                and "Refused flags · --model" in (item.description or "")
            ),
            error=missing,
        )
        assert not find(lambda item: FIXTURE_ARGUMENT in (item.description or ""))
        detected = json.loads(
            rex(
                "new",
                "Foreground fixture",
                "--json",
                "--shell=none",
                "--",
                "sleep",
                "325",
            )
        )
        until(
            "Settings identifies a live foreground detection",
            lambda: includes(
                "Foreground fixture",
                "printf",
                "Ready to resume",
                "Detected in foreground",
            ),
            error=missing,
        )
        rex("session", "kill", detected["session_id"])

    second, second_pane = fixture("secondary", "blocked")
    until(
        "background pane updates the Settings count without refresh",
        lambda: includes("Pane Resume Status", "1 ready to resume, 1 not eligible"),
    )
    until(
        "rejection reason is readable in Settings",
        lambda: includes("printf", "no matching trust rule"),
    )
    (directory / "secondary").write_text("ready")
    until(
        "live event updates the existing Settings window",
        lambda: includes("Pane Resume Status", "2 ready to resume, 0 not eligible"),
    )
    (directory / "secondary").write_text("blocked")
    until(
        "live event restores the blocked count",
        lambda: includes("1 ready to resume, 1 not eligible"),
    )
    dismiss_window(settings)

    perform("client.server.restart")
    prompt = ""

    def restart_summary():
        nonlocal prompt
        prompt = " ".join(word for word, _, _ in words((300, 70, 650, 550), psm=11))
        return all(
            line in prompt
            for line in (
                "1 pane is ready to resume",
                "1 pane is not eligible to resume",
            )
        )

    until(
        "restart prompt describes ready and ineligible panes",
        restart_summary,
        error=lambda message: AssertionError((message, prompt)),
    )
    close_window(process, window)

    restart()
    after = until(
        "Preview 25 resumed the same pane with a new process",
        lambda: report
        if (report := resume_record(session, pane)).get("owner", {}).get("pid")
        not in (None, before)
        and report.get("trusted")
        else None,
        seconds=12,
    )
    assert after["program"] == "python3"
    assert not resume_record(second, second_pane).get("trusted")
    (directory / "primary").write_text("exit")
    (directory / "secondary").write_text("exit")
    print(
        "PASS live resume Settings, trust rules, restart summary and private program recovery",
        flush=True,
    )
