"""Exercise project discovery and persistent session identity through Super+K."""

import json

from prior_settings import settings_words


def check_project_switcher(
    directory, rex, workspace, close_window, display, client_id, key, until
):
    root = directory / "workspace-a"
    discovered = root / "shared-project"
    pinned = directory / "workspace-b" / discovered.name
    discovered.mkdir(parents=True)
    pinned.mkdir(parents=True)

    config = directory / "rexorz"
    config.mkdir(exist_ok=True)
    mapping = config / "projects.json"
    (config / "layouts.json").write_text(
        json.dumps(
            {
                "default_session_layout": "elsewhere",
                "templates": [
                    {
                        "id": "elsewhere",
                        "name": "Elsewhere",
                        "tabs": [{"root": {"type": "pane", "cwd": "/"}}],
                    }
                ],
            }
        )
    )
    initial = json.loads(rex("new", "Control", "--json", "--", "/bin/sh"))["session_id"]
    process, window = workspace("--session", initial)
    until("project switcher workspace connected", lambda: client_id(process.pid))

    def api(session, method, **args):
        return json.loads(rex("api", "call", "-s", session, method, json.dumps(args)))

    def first_pane(session):
        return api(session, "session.view")["windows"][0]["focused_block_id"]

    def wait_for_terminal(session):
        block = first_pane(session)
        until(
            "project switcher terminal is ready",
            lambda: api(
                session, "com.superlogical.terminal.size", block_id=block, args={}
            )["owner"],
        )

    wait_for_terminal(initial)

    def directory_of(session):
        return api(
            session,
            "com.superlogical.terminal.list_dir",
            block_id=first_pane(session),
            args={"path": "", "limit": 1},
        )["path"]

    def projects():
        if mapping.exists():
            hosts = json.loads(mapping.read_text())["hosts"]
            if hosts:
                return next(iter(hosts.values()))
        return {"roots": [], "pins": [], "sessions": {}}

    def type_text(value):
        names = {
            "-": "minus",
            "/": "slash",
            " ": "space",
            ".": "period",
        }
        for character in value:
            if character == "_":
                key("Shift_L", "minus")
            else:
                key(names.get(character, character))

    def word(text, *, field=False):
        return any(
            value.rstrip("…:.") == text
            and 198 < left < 735
            and ((49 < top < 88) if field else (89 < top < 210))
            for value, left, top in settings_words(window, display)
        )

    def choose(query, found, *, open_picker=True):
        if open_picker:
            key("Super_L", "k")
        type_text(query)
        until(f"{query} picker result", lambda: word(found))
        key("Return")

    choose("manage projects", "manage")
    choose("add project root", "root", open_picker=False)
    until("project root path field", lambda: word("absolute", field=True))
    type_text(str(root))
    key("Return")
    until("saved project root", lambda: str(root) in projects()["roots"])
    until("project management resumes after save", lambda: word("sessions"))

    choose("pin folder", "pin", open_picker=False)
    until("pinned folder path field", lambda: word("absolute", field=True))
    type_text(str(pinned))
    key("Return")
    until("saved pin", lambda: str(pinned) in projects()["pins"])
    until("project management resumes after pin", lambda: word("sessions"))
    key("Escape")

    def mapped(path):
        return projects()["sessions"].get(str(path))

    def project_query(path):
        return f"{path.parent.name} {path.name}"

    def choose_project(path):
        choose(project_query(path), "shared-project")

    def cwd(session, path):
        until(f"terminal starts in {path}", lambda: directory_of(session) == str(path))

    choose_project(discovered)
    first = until("discovered project session mapping", lambda: mapped(discovered))
    cwd(first, discovered)

    choose_project(pinned)
    second = until("pinned project session mapping", lambda: mapped(pinned))
    cwd(second, pinned)
    assert len({first, second, initial}) == 3

    api(first, "session.set_label", label="Renamed by user")
    rex("send", "-s", first, "cd /\n")
    cwd(first, "/")
    close_window(process, window)
    process, window = workspace("--session", initial)
    until("project picker reconnects", lambda: client_id(process.pid))
    wait_for_terminal(initial)
    choose_project(discovered)

    def project_marker():
        output = rex("capture", "-s", first, "--trim")
        return "project-reuse-check" in output.splitlines()

    until(
        "project switcher closes after selecting the mapped session",
        lambda: not word("shared-project"),
    )
    type_text("echo project-reuse-check")
    key("Return")
    until("keyboard input goes to the remembered project", project_marker)
    assert mapped(discovered) == first
    assert directory_of(first) == "/"

    api(first, "session.destroy")
    choose_project(discovered)
    replacement = until(
        "a closed project session gets a new ID",
        lambda: candidate if (candidate := mapped(discovered)) != first else None,
    )
    cwd(replacement, discovered)
    assert mapped(pinned) == second

    choose("manage projects", "manage")
    choose("unpin folder", "unpin", open_picker=False)
    until("unpin is persisted", lambda: str(pinned) not in projects()["pins"])
    assert mapped(pinned) == second

    close_window(process, window)
    print("PASS project roots, pins, exact shell CWD, and session reuse/recreation")
