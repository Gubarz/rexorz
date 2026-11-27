#!/usr/bin/env python3
"""Run every native desktop scenario and record what it actually exercised."""

import argparse
import csv
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from suites import WORKSPACE_MODES

HERE = Path(__file__).resolve().parent


def scenarios(binary):
    python = [sys.executable, "-B"]
    workspace = [*python, HERE / "workspace.py", binary]
    yield "workspace", workspace
    for mode in WORKSPACE_MODES:
        yield mode, [*workspace, "--" + mode]
    presence = [*python, HERE / "presence.py", binary]
    yield "x11-presence", presence
    yield "wayland-presence", [*presence, "--wayland"]
    yield "wayland-workspace", [*presence, "--wayland", "--workspace"]
    yield "x11-window-resize", [*presence, "--window-resize"]
    yield "wayland-window-resize", [*presence, "--wayland", "--window-resize"]
    yield "wayland-ssh-file-clipboard", [*presence, "--wayland", "--ssh-file-clipboard"]
    yield (
        "updates",
        [
            "xvfb-run",
            "-a",
            "dbus-run-session",
            "--",
            *python,
            HERE / "updates.py",
            binary,
        ],
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--output-dir",
        type=Path,
        required=True,
        help="directory for logs and TSV results",
    )
    args = parser.parse_args()
    output = args.output_dir.resolve()
    output.mkdir(parents=True, exist_ok=True)
    if not shutil.which("rex"):
        parser.error("the installed Rex CLI is required")
    with (HERE.parents[1] / "tests/fixtures/mac-parity.tsv").open() as source:
        actions = [
            r["id"]
            for r in csv.DictReader(source, delimiter="\t")
            if r["kind"] == "action" and r["linux_action"] == "registered"
        ]
    checked = {name: [] for name in actions}
    invoked = {name: [] for name in actions}
    complete = True
    with tempfile.TemporaryDirectory(prefix="rex-native-audit-") as tmp:
        root = Path(tmp)
        binary = root / "rexorz"
        shutil.copy2(args.binary, binary)
        with binary.open("rb") as source:
            digest = hashlib.file_digest(source, "sha256").hexdigest()
        with (output / "scenarios.tsv").open("w") as results:
            writer = csv.writer(results, delimiter="\t", lineterminator="\n")
            writer.writerow(["scenario", "result", "desktop_sha256"])
            for suite, command in scenarios(binary):
                env = {**os.environ, "REX_AUDIT_ACTIONS": "1", "PYTHONOPTIMIZE": ""}
                log = output / (suite + ".log")
                with log.open("w") as stream:
                    try:
                        run = subprocess.run(
                            command, env=env, stdout=stream, stderr=subprocess.STDOUT
                        )
                        code = run.returncode
                    except FileNotFoundError as error:
                        print(error, file=stream)
                        code = 77
                lines = log.read_text(errors="replace").splitlines()
                if code == 77:
                    status = "skipped"
                elif code != 0:
                    status = "failed"
                elif any(re.match(r"SKIP\b", line) for line in lines):
                    status = "partial"
                elif not any(re.match(r"PASS\b", line) for line in lines):
                    status = "unconfirmed"
                else:
                    status = "passed"
                writer.writerow([suite, status, digest])
                results.flush()
                print(f"{status:7} {suite}  {log}", flush=True)
                if status != "passed":
                    complete = False
                    continue
                for name in {
                    line.removeprefix("PASS action ")
                    for line in lines
                    if line.startswith("PASS action ")
                }:
                    checked[name].append(suite)
                for line in set(lines):
                    if line.startswith("AUDIT dispatch "):
                        name = line.removeprefix("AUDIT dispatch ")
                        if name in invoked:
                            invoked[name].append(suite)
    with (output / "actions.tsv").open("w") as report:
        writer = csv.writer(report, delimiter="\t", lineterminator="\n")
        writer.writerow(["action", "named_behavior_check", "successful_cli_dispatch"])
        for name in actions:
            writer.writerow([name, ",".join(checked[name]), ",".join(invoked[name])])
    missing = [name for name in actions if not (checked[name] or invoked[name])]
    print(
        f"{sum(bool(suites) for suites in checked.values())}/{len(actions)} actions with named behavioral checks"
    )
    print(
        f"{len(actions) - len(missing)}/{len(actions)} actions with dispatch or behavioral evidence"
    )
    if missing:
        print("No runtime evidence for " + ", ".join(missing), file=sys.stderr)
    return 0 if complete and not missing else 1


if __name__ == "__main__":
    sys.exit(main())
