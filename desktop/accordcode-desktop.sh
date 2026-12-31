#!/bin/sh
# Development launcher: rebuild the embedded frontend before launching.
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH='' cd -- "$here/.." && pwd)
if [ -z "${ACCORDCODE_BIN:-}" ]; then
    if [ -x "$root/accordcode" ] && [ ! -f "$root/Cargo.toml" ]; then
        # A source-install generation or packaged desktop; never search PATH.
        export ACCORDCODE_BIN="$root/accordcode"
    else
        (cd "$root" && cargo build --locked --bin accordcode --target-dir "$root/target")
        export ACCORDCODE_BIN="$root/target/debug/accordcode"
    fi
fi
exec /usr/bin/python3 -I "$here/desktop.py" "$@"
