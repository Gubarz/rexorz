"""Check headless skill commands using private Rex skills and preferences."""

import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile


def check_skill_cli(binary, directory):
    rex_skill = directory / "skills/rex/SKILL.md"
    rex_skill.parent.mkdir(parents=True)
    original_rex = "Upstream Rex guidance\n"
    rex_skill.write_text(original_rex)
    report = directory / "rex-status.json"
    report.write_text(
        json.dumps(
            {
                "harnesses": [
                    {
                        "items": [
                            {
                                "kind": "skill",
                                "state": "current",
                                "path": str(rex_skill.parent),
                            }
                        ]
                    }
                ]
            }
        )
    )
    tools = directory / "bin"
    tools.mkdir()
    rex = tools / "rex"
    rex.write_text(
        '#!/bin/sh\n[ "$*" = "skill status --json" ] || exit 99\n'
        f"exec /bin/cat {shlex.quote(str(report))}\n"
    )
    rex.chmod(0o700)
    env = os.environ | {
        "PATH": f"{tools}:{os.environ['PATH']}",
        "XDG_CONFIG_HOME": str(directory / "config"),
        "XDG_DATA_HOME": str(directory / "data"),
        "XDG_RUNTIME_DIR": str(directory / "runtime"),
    }
    for name in ("DISPLAY", "WAYLAND_DISPLAY", "REXORZ_UPDATE_HANDOFF"):
        env.pop(name, None)

    def call(operation):
        result = subprocess.run(
            [binary, "skill", operation, "--json"],
            env=env,
            capture_output=True,
            text=True,
            timeout=10,
            check=True,
        )
        return json.loads(result.stdout)

    companion = directory / "skills/rexorz/SKILL.md"
    config = directory / "config/rexorz/preferences.json"
    automatic_update = "client.setting.general.agent_skills.auto_update"
    initial = call("status")
    assert initial["skills"] == [{"path": str(companion), "state": "disabled"}]
    assert (
        not initial["automatic_update"]
        and not companion.exists()
        and not config.exists()
    )
    installed = call("setup")
    assert installed["skills"][0]["state"] == "current"
    assert not installed["automatic_update"] and not config.exists()
    assert "<!-- rexorz:start -->" in companion.read_text()
    assert call("remove")["automatic_update"] is False
    assert not companion.exists()
    assert call("status")["skills"][0]["state"] == "disabled"
    assert json.loads(config.read_text())["options"][automatic_update] is False

    store = directory / "data/rexorz/server"
    store.mkdir(parents=True, mode=0o700)
    name = "a" * 64
    (store / name).mkdir(mode=0o700)
    managed = store / name / "rex"
    managed.write_text(rex.read_text())
    managed.chmod(0o700)
    selection = store / "selected"
    selection.write_text(name)
    selection.chmod(0o600)
    rex.write_text("#!/bin/sh\nexit 99\n")
    assert call("status")["rex_skill_installed"]
    rex.write_text(managed.read_text())

    user_text = "---\nname: rexorz\ndescription: My guidance\n---\nUser notes\n"
    companion.write_text(user_text)
    assert call("setup")["automatic_update"] is False
    assert companion.read_text().startswith(user_text)
    preferences = json.loads(config.read_text())
    preferences["options"][automatic_update] = True
    config.write_text(json.dumps(preferences))
    assert call("setup")["automatic_update"] is True
    call("remove")
    assert companion.read_text().strip() == user_text.strip()
    assert rex_skill.read_text() == original_rex

    report.write_text('{"harnesses":[]}')
    missing = call("status")
    assert not missing["rex_skill_installed"] and missing["skills"] == []
    failure = subprocess.run(
        [binary, "skill", "setup"], env=env, capture_output=True, text=True, timeout=10
    )
    assert failure.returncode and "rex skill setup" in failure.stderr
    assert not call("status")["automatic_update"]
    print("PASS headless skill status/setup/remove and file ownership", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="rexorz-skill-cli-") as temp:
        check_skill_cli(str(Path(sys.argv[1]).resolve()), Path(temp))
