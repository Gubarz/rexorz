#!/usr/bin/env bash
set -euo pipefail

toolchain=$(realpath -m -- "${1:?Usage: macos-toolchain.sh TOOLCHAIN_DIRECTORY}")
mkdir -p -- "$toolchain"

xmac_tag=15a873d4b961
xmac_checksum=5b0af73a7d1d79d5944f15fafcae79d61c502f9e9912c877d88841845ea1c1a7
xmac="$toolchain/xmac"
if [[ ! -x "$xmac" ]]; then
    curl --fail --silent --show-error --location --retry 3 \
        "https://github.com/Jarred-Sumner/xmac/releases/download/$xmac_tag/xmac-linux-x64" \
        -o "$xmac"
    printf '%s  %s\n' "$xmac_checksum" "$xmac" | sha256sum --check
    chmod +x -- "$xmac"
fi
printf '%s  %s\n' "$xmac_checksum" "$xmac" | sha256sum --check --status

sdk="$toolchain/sdk/SDKs/MacOSX15.5.sdk"
if [[ ! -f "$sdk/SDKSettings.json" ]]; then
    XMAC_CACHE_DIR="$toolchain/cache" "$xmac" splat --accept-license \
        --release 16.4 --sdk 15 --output "$toolchain/sdk"
fi
test -f "$sdk/SDKSettings.json"

signer="$toolchain/rcodesign"
if [[ ! -x "$signer" ]]; then
    signer_archive=apple-codesign-0.29.0-x86_64-unknown-linux-musl.tar.gz
    curl --fail --silent --show-error --location --retry 3 \
        "https://github.com/indygreg/apple-platform-rs/releases/download/apple-codesign/0.29.0/$signer_archive" \
        -o "$toolchain/$signer_archive"
    printf '%s  %s\n' \
        'dbe85cedd8ee4217b64e9a0e4c2aef92ab8bcaaa41f20bde99781ff02e600002' \
        "$toolchain/$signer_archive" | sha256sum --check
    tar -xzf "$toolchain/$signer_archive" -C "$toolchain" --strip-components=1 \
        "${signer_archive%.tar.gz}/rcodesign"
fi

lld="$(rustc --print target-libdir)/../bin/gcc-ld/ld64.lld"
test -x "$lld"
cc="$toolchain/sdk/bin/arm64-apple-darwin-cc"
cxx="$toolchain/sdk/bin/arm64-apple-darwin-c++"
{
    printf 'export SDKROOT=%q\n' "$sdk"
    printf 'export MACOSX_DEPLOYMENT_TARGET=12.0\n'
    printf 'export XMAC_LLD=%q\n' "$lld"
    printf 'export CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER=%q\n' "$cc"
    printf 'export CC_aarch64_apple_darwin=%q\n' "$cc"
    printf 'export CXX_aarch64_apple_darwin=%q\n' "$cxx"
    printf 'export AR_aarch64_apple_darwin=%q\n' "$(command -v llvm-ar)"
    printf 'export RCODESIGN=%q\n' "$signer"
} > "$toolchain/rexorz-env.sh"
