#!/bin/sh
set -eu
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
if [ -z "${ACCORDCODE_BIN:-}" ]; then
    for build in debug release; do
        if [ -x "$here/../target/$build/accordcode" ]; then
            export ACCORDCODE_BIN="$here/../target/$build/accordcode"
            break
        fi
    done
fi
exec /usr/bin/python3 -I "$here/desktop.py" "$@"
