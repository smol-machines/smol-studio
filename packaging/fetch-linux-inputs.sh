#!/usr/bin/env bash
# Fetch the two pinned Linux x86_64 distributions into a fresh build directory.
set -euo pipefail
lock=$(cd "$(dirname "$0")" && pwd)/linux-x86_64-inputs.sha256
dest=${1:?Usage: fetch-linux-inputs.sh DIRECTORY}
mkdir -p "$dest"
cd "$dest"
for tool in smol smolvm; do
    archive=$(awk -v prefix="^$tool-" '$2 ~ prefix {print $2}' "$lock")
    [[ $archive =~ ^(smol|smolvm)-([0-9]+\.[0-9]+\.[0-9]+)-linux-x86_64\.tar\.gz$ ]] || exit 1
    gh release download "v${BASH_REMATCH[2]}" --repo "smol-machines/$tool" --pattern "$archive"
done
sha256sum -c "$lock"
