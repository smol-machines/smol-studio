#!/usr/bin/env bash
# Assemble the native provider from a fixed revision, without a user installation.
set -euo pipefail
output=${1:?Pass an output directory}
revision=c2108e5c757a9afcd955f228507b20328d1e22e6
mkdir -p "$output"
output=$(cd "$output" && pwd)
work=$(mktemp -d)
trap 'find "$work" -depth -delete' EXIT
gh api "repos/smol-machines/mighty/tarball/$revision" >"$work/source.tar.gz"
unset GH_TOKEN GITHUB_TOKEN
mkdir "$work/src"
tar -xzf "$work/source.tar.gz" -C "$work/src" --strip-components=1
cd "$work/src"
export CARGO_TARGET_DIR="$work/target"
CARGO_PROFILE_RELEASE_DEBUG=0 CARGO_PROFILE_RELEASE_STRIP=debuginfo \
    cargo build --locked --release --bin mighty
name=mighty
if [[ -f "$CARGO_TARGET_DIR/release/mighty.exe" ]]; then name=mighty.exe; fi
binary="$CARGO_TARGET_DIR/release/$name"
if [[ $(uname -s) == Darwin ]]; then
    codesign --force --sign - --identifier com.smolmachines.studio.mighty "$binary"
    codesign --verify --strict "$binary"
fi
"$binary" --version
install -m 755 "$binary" "$output/$name"
