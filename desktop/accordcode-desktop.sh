#!/usr/bin/env bash
# AccordCode desktop shell: starts a private loopback API server and opens the
# bundled Web UI in a dedicated Chromium app window when available, otherwise
# in the default browser / prints the URL. No external ports are opened.
set -euo pipefail

CWD="$(pwd)"
STORAGE="${ACCORDCODE_STORAGE:-${XDG_DATA_HOME:-$HOME/.local/share}/accordcode/connections}"
PORT="0"
NO_OPEN=0
BROWSER_BIN=""
SANDBOX="workspace-write"

while [ $# -gt 0 ]; do
  case "$1" in
    --cwd) CWD="$2"; shift 2 ;;
    --storage) STORAGE="$2"; shift 2 ;;
    --port) PORT="$2"; shift 2 ;;
    --sandbox) SANDBOX="$2"; shift 2 ;;
    --browser) BROWSER_BIN="$2"; shift 2 ;;
    --no-open) NO_OPEN=1; shift ;;
    --help|-h)
      cat <<USAGE
Usage: accordcode-desktop.sh [--cwd DIR] [--storage DIR] [--port PORT]
                             [--sandbox read-only|workspace-write] [--browser PATH] [--no-open]
Starts a local AccordCode HTTP server on 127.0.0.1 (ephemeral port by default)
and opens the Web UI. The server and temporary browser profile are cleaned up on exit.
USAGE
      exit 0
      ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done

if [ -n "${ACCORDCODE_BIN:-}" ]; then
  BIN="$ACCORDCODE_BIN"
elif command -v accordcode >/dev/null 2>&1; then
  BIN="$(command -v accordcode)"
else
  SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  for candidate in "$SCRIPT_DIR/../target/release/accordcode" "$SCRIPT_DIR/../target/debug/accordcode"; do
    if [ -x "$candidate" ]; then BIN="$candidate"; break; fi
  done
fi
if [ -z "${BIN:-}" ] || [ ! -x "$BIN" ]; then
  echo "accordcode binary not found; set ACCORDCODE_BIN or build with cargo" >&2
  exit 1
fi

if [ ! -d "$STORAGE" ]; then
  mkdir -p "$STORAGE"
  chmod 700 "$STORAGE"
fi
if [ "$(stat -c %a "$STORAGE" 2>/dev/null || stat -f %Lp "$STORAGE" 2>/dev/null || echo 700)" != "700" ]; then
  echo "Storage directory must be private (chmod 700 $STORAGE)" >&2
  exit 1
fi

TMPDIR_RUN="$(mktemp -d "${TMPDIR:-/tmp}/accordcode-desktop.XXXXXX")"
SERVER_PID=""
BROWSER_PID=""
cleanup() {
  if [ -n "$BROWSER_PID" ]; then kill "$BROWSER_PID" 2>/dev/null || true; fi
  if [ -n "$SERVER_PID" ]; then kill -TERM "$SERVER_PID" 2>/dev/null || true; wait "$SERVER_PID" 2>/dev/null || true; fi
  rm -rf "$TMPDIR_RUN"
}
trap cleanup EXIT INT TERM

TOKEN="$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
"$BIN" serve --storage "$STORAGE" --cwd "$CWD" --port "$PORT" --token "$TOKEN" --sandbox "$SANDBOX" \
  >"$TMPDIR_RUN/server.out" 2>"$TMPDIR_RUN/server.err" &
SERVER_PID=$!

BASE_URL=""
for _ in $(seq 1 100); do
  BASE_URL="$(sed -n 's/^ACCORDCODE_SERVER_URL=//p' "$TMPDIR_RUN/server.out" | head -n1)"
  if [ -n "$BASE_URL" ]; then break; fi
  if ! kill -0 "$SERVER_PID" 2>/dev/null; then
    cat "$TMPDIR_RUN/server.err" >&2
    exit 1
  fi
  sleep 0.05
done
if [ -z "$BASE_URL" ]; then
  echo "AccordCode server did not report a URL" >&2
  cat "$TMPDIR_RUN/server.err" >&2
  exit 1
fi
URL="$BASE_URL/#token=$TOKEN"
echo "AccordCode Web UI: $BASE_URL"

if [ "$NO_OPEN" = "1" ]; then
  echo "$URL" > "${ACCORDCODE_DESKTOP_URL_FILE:-$TMPDIR_RUN/url}"
  wait "$SERVER_PID"
  exit 0
fi

if [ -z "$BROWSER_BIN" ]; then
  for candidate in /opt/google/chrome/chrome google-chrome google-chrome-stable chromium chromium-browser; do
    if command -v "$candidate" >/dev/null 2>&1 || [ -x "$candidate" ]; then BROWSER_BIN="$candidate"; break; fi
  done
fi

if [ -n "$BROWSER_BIN" ]; then
  PROFILE_DIR="$TMPDIR_RUN/profile"
  mkdir -p "$PROFILE_DIR"
  "$BROWSER_BIN" --app="$URL" --user-data-dir="$PROFILE_DIR" --no-first-run --no-default-browser-check \
    >/dev/null 2>&1 &
  BROWSER_PID=$!
  # Keep the server alive while the app window (or server) runs.
  while kill -0 "$SERVER_PID" 2>/dev/null; do
    if ! kill -0 "$BROWSER_PID" 2>/dev/null; then break; fi
    sleep 0.5
  done
elif command -v xdg-open >/dev/null 2>&1; then
  xdg-open "$URL" >/dev/null 2>&1 || true
  wait "$SERVER_PID"
else
  echo "No browser found. Open: $URL"
  wait "$SERVER_PID"
fi
