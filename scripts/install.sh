#!/usr/bin/env bash
# For a first install use the owner-issued, digest-pinned bootstrap command.
# This wrapper also supports a trusted checkout and bash -s from Fish.
set -euo pipefail
umask 077
client_sha=0578b50b7c0b6f2f7021047ec5b73818fe2fef7e5d16160f606fd7542636ad85
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
client="$work/release_client.py"
if [[ -n "${BASH_SOURCE[0]:-}" ]]; then
  cp -- "$(dirname -- "${BASH_SOURCE[0]}")/../desktop/release_client.py" "$client"
else
  curl -q -fsSL --proto '=https' --proto-redir '=https' --max-filesize 131072 --max-time 45 \
    https://github.com/erskrayy/accordcode/releases/latest/download/release_client.py -o "$client"
fi
printf '%s  %s\n' "$client_sha" "$client" | sha256sum -c --status -
python3 -I -B "$client" "$@"
