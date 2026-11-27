#!/usr/bin/env python3

import argparse
import json
from pathlib import Path
import subprocess


def main():
    parser = argparse.ArgumentParser(
        description="Check a Rex executable against a release target and version pin."
    )
    parser.add_argument("binary", type=Path)
    parser.add_argument("--platform", required=True, help="Rex OS and architecture ID")
    parser.add_argument("--version", required=True, help="Expected Rex version")
    args = parser.parse_args()

    try:
        result = subprocess.run(
            [
                args.binary.resolve(strict=True),
                "--autostart=false",
                "version",
                "--json",
            ],
            capture_output=True,
            check=True,
            timeout=15,
        )
        metadata = json.loads(result.stdout)
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        raise SystemExit(
            f"Could not read Rex version from {args.binary}: {error}"
        ) from error

    if not isinstance(metadata, dict):
        raise SystemExit(f"Invalid Rex version information from {args.binary}")
    for field, expected in (("platform", args.platform), ("rex_version", args.version)):
        actual = metadata.get(field)
        if actual != expected:
            raise SystemExit(f"Expected Rex {field} {expected!r}, found {actual!r}")
    print(f"Rex {args.version} ({args.platform})")


if __name__ == "__main__":
    main()
