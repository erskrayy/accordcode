#!/usr/bin/env bash
# Owner / isolated QA test: the archive, manifest and detached signature are siblings.
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
archive="$(realpath "${1:?pass the signed Linux archive}")"
cd "$root"
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
export HOME="$tmp/home" XDG_DATA_HOME="$tmp/home/.local/share" ACCORDCODE_ALLOW_PARALLEL_INSTALL=1
unset ACCORDCODE_INSTALL_DIR ACCORDCODE_BIN ACCORDCODE_UPDATE_MANIFEST
app="$XDG_DATA_HOME/accordcode-app"
mkdir -p "$app/releases/legacy" "$XDG_DATA_HOME/accordcode"
echo 0.0.1 > "$app/releases/legacy/version"
ln -s releases/legacy "$app/current"
echo preserved > "$XDG_DATA_HOME/accordcode/session"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
for pass in 1 2; do
  bash scripts/install.sh --bundle "$archive" --version "$version"
  "$HOME/.local/bin/accordcode" --version | grep -F "$version"
  "$HOME/.local/bin/accordcode-desktop" --version | grep -F "$(cat "$app/current/revision")"
  test "$(find "$XDG_DATA_HOME/applications" -name '*accordcode*.desktop' | wc -l)" = 1
  if [ "$pass" = 1 ]; then first="$(readlink "$app/current")"; else test "$(readlink "$app/current")" = "$first"; fi
done
mkdir "$tmp/modified"
cp "$archive" "$(dirname "$archive")"/linux-install-manifest-v2.json{,.sig} "$tmp/modified/"
echo damaged >> "$tmp/modified/$(basename "$archive")"
if bash scripts/install.sh --bundle "$tmp/modified/$(basename "$archive")"; then exit 1; fi
test "$(readlink "$app/current")" = "$first"
grep -qx preserved "$XDG_DATA_HOME/accordcode/session"
grep -qx 0.0.1 "$app/releases/legacy/version"
