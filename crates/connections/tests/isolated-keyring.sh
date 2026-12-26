#!/bin/sh
set -eu
umask 077
: "${CARGO_TARGET_DIR:?use an absolute private target directory}"
cargo build --locked --offline -p accordcode-connections --example isolated_keyring
root=$(mktemp -d "$CARGO_TARGET_DIR/keyring.XXXXXXXX")
trap 'rm -rf "$root"' EXIT
for phase in locked cleanup; do
mkdir "$root/$phase"
env -i PATH=/usr/bin:/bin HOME="$root" XDG_RUNTIME_DIR="$root/$phase" XDG_DATA_HOME="$root/data" XDG_CONFIG_HOME="$root/config" TMPDIR="$root" ACCORDCODE_DISPOSABLE_KEYRING=yes dbus-run-session -- sh -eu -c '
    export GNOME_KEYRING_CONTROL="$XDG_RUNTIME_DIR/keyring"
    mkdir "$GNOME_KEYRING_CONTROL"
    printf dummy | gnome-keyring-daemon --unlock --components=secrets --control-directory="$GNOME_KEYRING_CONTROL"
    "$1" "$2"
' sh "$CARGO_TARGET_DIR/debug/examples/isolated_keyring" "$phase"
done
