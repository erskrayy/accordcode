#!/usr/bin/env bash
# Deliberately separate packaging & signing. Do not release proof APKs.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
[ "$#" -ge 2 ] || { echo "Usage: prepare.sh verification-cache-dir output-dir [patchelf-path]" >&2; exit 1; }
cache=$1
output=$2
patchelf=${3:-patchelf}
mkdir -p "$cache" "$output"
cache=$(cd "$cache" && pwd)
output=$(cd "$output" && pwd)
cp "$here/autobuild-key.gpg" "$cache"
cd "$cache"
base=https://packages.termux.dev/apt/termux-main/dists/stable
if [ ! -e InRelease ]; then curl --proto '=https' -fsSL "$base/InRelease" -o InRelease; fi
for arch in aarch64 x86_64; do
    [ -e "$arch.gz" ] || curl --proto '=https' -fsSL "$base/main/binary-$arch/Packages.gz" -o "$arch.gz"
    python3 "$here/fetch.py" "$arch"
    abi=$arch; [ "$arch" != aarch64 ] || abi=arm64-v8a
    python3 "$here/relocate.py" --abi "$abi" --unpack "$cache/$arch/unpack" --output "$output" --package-metadata "$cache/$arch/packages.json" --patchelf "$patchelf"
done
cp InRelease aarch64.gz x86_64.gz "$output/manifest"/
python3 "$here/owners.py" --debs "$cache/x86_64" --manifest "$output/manifest/x86_64.json" --output "$output/manifest"
sha256sum "$output"/manifest/*.json

# Optional documented headless-only ABI shim, never silently substituted.
if [ "${ACCORD_HEADLESS_JACK_SHIM:-0}" = 1 ]; then
    "$here/headless/build-shim.sh" "$output"
fi
