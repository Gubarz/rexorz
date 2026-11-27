#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

source_dir=${1:-target/x86_64-pc-windows-gnu/release}
output_dir=${2:-target/share}
expected_version=${3:-}
artifact=rexorz-windows-x86_64.zip
script_dir=$(dirname -- "${BASH_SOURCE[0]}")
mkdir -p -- "$output_dir"
stage=$(mktemp -d -- "$output_dir/.share.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

x86_64-w64-mingw32-objdump -f "$source_dir/rexorz.exe" | grep -F 'file format pei-x86-64'
x86_64-w64-mingw32-strip --strip-all -o "$stage/rexorz.exe" -- "$source_dir/rexorz.exe"
if [[ -n "$expected_version" ]] &&
    ! strings -a -- "$stage/rexorz.exe" | awk -v version="$expected_version" '
        index($0, version) { found = 1 }
        END { exit !found }
    '; then
    printf 'rexorz.exe is missing release version %s\n' "$expected_version" >&2
    exit 1
fi
x86_64-w64-mingw32-objdump -p "$stage/rexorz.exe" | grep -F 'Entry: ID: 0x000018,'
install -m644 -- "$script_dir/../assets/fonts/LICENSES.txt" "$stage/rexorz-font-licenses.txt"

(
    cd "$stage"
    zip -q -X "$artifact" rexorz.exe rexorz-font-licenses.txt
    unzip -t "$artifact"
    sha256sum "$artifact" > "$artifact.sha256"
)
mv -f -- "$stage/$artifact" "$stage/$artifact.sha256" "$output_dir/"
