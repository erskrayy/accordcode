#!/usr/bin/env bash
# Exercise the packaged CLI and GTK launcher without touching an installed copy.
set -euo pipefail
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
tar -xzf "${1:?pass the packaged Linux archive}" -C "$tmp"
cd "$tmp"/AccordCode-*-linux-*
export HOME="$tmp/home" XDG_DATA_HOME="$tmp/home/.local/share"
unset ACCORDCODE_INSTALL_DIR ACCORDCODE_BIN ACCORDCODE_UPDATE_MANIFEST
app="$XDG_DATA_HOME/accordcode-app"
mkdir -p "$app/releases/legacy" "$XDG_DATA_HOME/accordcode"
echo 1.0.7 > "$app/releases/legacy/version"
ln -s releases/legacy "$app/current"
echo preserved > "$XDG_DATA_HOME/accordcode/session"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)"
first=""
for run in 1 2; do
  bash install.sh --version "$version"
  "$HOME/.local/bin/accordcode" --version | grep -F "$version"
  "$HOME/.local/bin/accordcode-desktop" --version | grep -F "$(cat revision)"
  test "$(find "$XDG_DATA_HOME/applications" -name '*accordcode*.desktop' | wc -l)" = 1
  if [ "$run" = 1 ]; then first="$(readlink "$app/current")"; else test "$(readlink "$app/current")" = "$first"; fi
done
current="$(readlink "$app/current")"
echo damaged >> accordcode
if bash install.sh 2>/dev/null; then exit 1; fi
test "$(readlink "$app/current")" = "$current"
grep -qx preserved "$XDG_DATA_HOME/accordcode/session"
grep -qx 1.0.7 "$app/releases/legacy/version"
