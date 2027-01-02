#!/usr/bin/env bash
# For a first install use the owner-issued, digest-pinned bootstrap command.
# This wrapper also supports a trusted checkout and bash -s from Fish.
set -euo pipefail
umask 077
# Checkout and published client pins move independently.
client_sha=1c1fd6d22d47ef5a381d59bbfe3e4a2720b479c7df76b79f49be34401866395e
remote_client_sha=1c1fd6d22d47ef5a381d59bbfe3e4a2720b479c7df76b79f49be34401866395e
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
client="$work/release_client.py"
if [[ -n "${BASH_SOURCE[0]:-}" ]]; then
  cp -- "$(dirname -- "${BASH_SOURCE[0]}")/../desktop/release_client.py" "$client"
else
  client_sha="$remote_client_sha"
  curl -q -fsSL --proto '=https' --proto-redir '=https' --max-filesize 131072 --max-time 45 \
    https://github.com/erskrayy/accordcode/releases/latest/download/release_client.py -o "$client"
fi
printf '%s  %s\n' "$client_sha" "$client" | sha256sum -c --status -
python3 -I -B "$client" "$@"
