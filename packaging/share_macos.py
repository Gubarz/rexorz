#!/usr/bin/env python3

import argparse
import hashlib
import os
from pathlib import Path
import plistlib
import re
import shutil
import struct
import subprocess
import tempfile
import tomllib
import zipfile

PACKAGE = "rexorz-macos-arm64.zip"
APP_NAME = "Rexorz.app"
DEPLOYMENT = "12.0"
DESKTOP = "rexorz"
PACKAGING = Path(__file__).resolve().parent


def verify_binary(binary, version):
    data = binary.read_bytes()
    if len(data) < 32:
        raise SystemExit(f"{binary.name} is missing a Mach-O header")
    magic, cpu, _, kind, count, size = struct.unpack_from("<6I", data)
    if (magic, cpu, kind) != (0xFEEDFACF, 0x0100000C, 2):
        raise SystemExit(f"{binary.name} must be an Apple Silicon executable")

    offset = 32
    end = offset + size
    deployment = None
    for _ in range(count):
        if offset + 8 > min(len(data), end):
            raise SystemExit(f"{binary.name} has a truncated Mach-O load command")
        command, command_size = struct.unpack_from("<2I", data, offset)
        if command_size < 8 or offset + command_size > min(len(data), end):
            raise SystemExit(f"{binary.name} has an invalid Mach-O load command size")
        if command == 0x32 and command_size >= 24:
            deployment = struct.unpack_from("<2I", data, offset + 8)
        offset += command_size
    major, minor = map(int, DEPLOYMENT.split("."))
    if deployment != (1, (major << 16) | (minor << 8)):
        raise SystemExit(f"{binary.name} must target macOS {DEPLOYMENT}")
    if version.encode() not in data:
        raise SystemExit(
            f"{binary.name} does not contain the expected version {version}"
        )


def write_resources(contents, version):
    release = re.match(r"v(\d+\.\d+\.\d+)(?:[-+]|$)", version)
    if release:
        bundle_version = release[1]
    else:
        with (PACKAGING.parent / "Cargo.toml").open("rb") as manifest:
            bundle_version = tomllib.load(manifest)["package"]["version"]

    with (contents / "Info.plist").open("wb") as info:
        plistlib.dump(
            {
                "CFBundleDisplayName": "Rexorz",
                "CFBundleExecutable": DESKTOP,
                "CFBundleIconFile": "Rexorz.icns",
                "CFBundleIdentifier": "io.github.gubarz.Rexorz",
                "CFBundleInfoDictionaryVersion": "6.0",
                "CFBundleName": "Rexorz",
                "CFBundlePackageType": "APPL",
                "CFBundleShortVersionString": bundle_version,
                "CFBundleVersion": bundle_version,
                "LSMinimumSystemVersion": DEPLOYMENT,
                "NSHighResolutionCapable": True,
                "NSPrincipalClass": "NSApplication",
                "RexorzBuildVersion": version,
            },
            info,
        )

    resources = contents / "Resources"
    resources.mkdir()
    icon = (PACKAGING / "rexorz.png").read_bytes()
    image = struct.pack(">4sI", b"ic08", len(icon) + 8) + icon
    (resources / "Rexorz.icns").write_bytes(
        struct.pack(">4sI", b"icns", len(image) + 8) + image
    )
    shutil.copyfile(
        PACKAGING.parent / "assets/fonts/LICENSES.txt",
        resources / "rexorz-font-licenses.txt",
    )


def package(source, output, version):
    signer = os.environ.get("RCODESIGN", "rcodesign")
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix=".share.", dir=output) as temporary:
        stage = Path(temporary)
        app = stage / APP_NAME
        contents = app / "Contents"
        executables = contents / "MacOS"
        executables.mkdir(parents=True)
        binary = source / DESKTOP
        verify_binary(binary, version)
        installed = executables / DESKTOP
        shutil.copyfile(binary, installed)
        installed.chmod(0o755)
        write_resources(contents, version)

        subprocess.run([signer, "sign", "--config-file", "/dev/null", app], check=True)
        signature = subprocess.check_output(
            [signer, "print-signature-info", "--config-file", "/dev/null", installed],
            text=True,
        )
        if "CodeSignatureFlags(ADHOC" not in signature:
            raise SystemExit(f"{DESKTOP} is missing its ad-hoc signature")
        if not (contents / "_CodeSignature/CodeResources").is_file():
            raise SystemExit("The macOS app resources were not sealed")

        archive = stage / PACKAGE
        with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as bundle:
            for entry in sorted(app.rglob("*")):
                bundle.write(entry, entry.relative_to(stage))
        with zipfile.ZipFile(archive) as bundle:
            bad_entry = bundle.testzip()
            if bad_entry is not None:
                raise SystemExit(f"Could not verify archived file {bad_entry}")

        with archive.open("rb") as payload:
            digest = hashlib.file_digest(payload, "sha256").hexdigest()
        checksum = stage / f"{PACKAGE}.sha256"
        checksum.write_text(f"{digest}  {PACKAGE}\n", encoding="ascii")
        archive.replace(output / PACKAGE)
        checksum.replace(output / checksum.name)


def main():
    parser = argparse.ArgumentParser(
        description="Package the Apple Silicon Rexorz release."
    )
    parser.add_argument("version", help="Version embedded in the Rexorz executable")
    parser.add_argument(
        "--source", type=Path, default=Path("target/aarch64-apple-darwin/release")
    )
    parser.add_argument("--output", type=Path, default=Path("target/share"))
    args = parser.parse_args()
    package(args.source, args.output, args.version)


if __name__ == "__main__":
    main()
