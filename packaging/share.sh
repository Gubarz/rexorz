#!/usr/bin/env bash
set -euo pipefail
export LC_ALL=C

source_binary=${1:-target/release/rexorz}
output_dir=${2:-target/share}
artifact=rexorz-linux-x86_64
licenses=rexorz-font-licenses.txt
script_dir=$(dirname -- "${BASH_SOURCE[0]}")
mkdir -p -- "$output_dir"
stage=$(mktemp -d -- "$output_dir/.share.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT

strip --strip-all -o "$stage/$artifact" -- "$source_binary"
machine=$(readelf --file-header "$stage/$artifact" | awk -F ': *' '/Machine:/ { print $2 }')
glibc=$(readelf --version-info "$stage/$artifact" |
    awk '$2 == "Name:" && $3 ~ /^GLIBC_[0-9]/ { print $3 }' | sort -V | tail -n 1)
newest=$(printf '%s\n' "$glibc" GLIBC_2.43 | sort -V | tail -n 1)
if [[ "$machine" != 'Advanced Micro Devices X86-64' || -z "$glibc" || "$newest" != GLIBC_2.43 ]]; then
    printf '%s requires x86-64 with glibc up to GLIBC_2.43. Found %s and %s.\n' \
        "$artifact" "${machine:-unknown machine}" "${glibc:-no glibc requirement}" >&2
    exit 1
fi
touch -r "$source_binary" -- "$stage/$artifact"

install -m644 -- "$script_dir/../assets/fonts/LICENSES.txt" "$stage/$licenses"
tar --owner=0 --group=0 --numeric-owner -C "$stage" -cf - "$artifact" "$licenses" |
    xz -T2 -8 > "$stage/$artifact.tar.xz"
tar -xOf "$stage/$artifact.tar.xz" "$artifact" | cmp - "$stage/$artifact"

exec {output_lock}<"$output_dir"
flock -x "$output_lock"
mv -T -- "$stage/$artifact" "$output_dir/$artifact"
mv -T -- "$stage/$artifact.tar.xz" "$output_dir/$artifact.tar.xz"
mv -T -- "$stage/$licenses" "$output_dir/$licenses"
sha256sum -- "$output_dir/$artifact" "$output_dir/$artifact.tar.xz"
