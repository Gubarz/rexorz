#!/usr/bin/env bash
set -euo pipefail

sudo apt-get update -qq
sudo apt-get install -y --no-install-recommends \
  clang libfontconfig1-dev libfreetype-dev libwayland-dev \
  libx11-xcb-dev libxcb1-dev libxkbcommon-x11-dev pkg-config
rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal "$@"

zig_home="$HOME/.cache/rexorz/zig-0.17.0"
if [[ ! -x "$zig_home/zig" ]]; then
  zig_archive="zig-x86_64-linux-0.17.0.tar.xz"
  cd "$RUNNER_TEMP"
  curl --fail --silent --show-error --location --retry 3 \
    "https://ziglang.org/download/0.17.0/$zig_archive" -o "$zig_archive"
  printf '%s  %s\n' '1cbe9df9f27e6b78d14ccbca43b6703a404ef79ef1c463de901d7f088d4e2026' "$zig_archive" |
    sha256sum --check
  mkdir -p "$zig_home"
  tar -xf "$zig_archive" --strip-components=1 -C "$zig_home"
fi
printf 'ZIG=%s/zig\n' "$zig_home" >> "$GITHUB_ENV"
