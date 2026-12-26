#!/usr/bin/env bash
# AccordCode installer/updater for Linux and macOS.
# Verifies SHA-256 from a release manifest and atomically replaces the binary.
# Settings and session storage are never touched.
set -euo pipefail

VERSION=""
TARGET=""
INSTALL_DIR="${ACCORDCODE_INSTALL_DIR:-$HOME/.local/bin}"
MANIFEST="${ACCORDCODE_UPDATE_MANIFEST:-}"
BINARY_NAME="accordcode"

usage() {
  cat <<USAGE
Usage: scripts/install.sh [options]
Installs or updates the AccordCode binary.
Options:
  --version VERSION        Release version (informational for default manifest URL)
  --target TRIPLE          Rust target triple (default: detected host)
  --dir DIR                Installation directory (default: \$HOME/.local/bin)
  --manifest URL|PATH      Manifest URL or local file (or ACCORDCODE_UPDATE_MANIFEST)
  --base-url URL           Base URL for default manifest-<version>.json
  --help                   Show this help
Manifest format:
  {"version":"0.2.0","targets":{"<triple>":{"url":"https://...","sha256":"...","size":123}}}
Only HTTPS or loopback HTTP URLs are accepted. Existing settings in ~/.accordcode
and sessions in the AccordCode storage directory are preserved.
USAGE
}

while [ $# -gt 0 ]; do
  case "$1" in
    --version) VERSION="$2"; shift 2 ;;
    --target) TARGET="$2"; shift 2 ;;
    --dir) INSTALL_DIR="$2"; shift 2 ;;
    --manifest) MANIFEST="$2"; shift 2 ;;
    --base-url) BASE_URL="$2"; shift 2 ;;
    --help|-h) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
done

if [ -z "$TARGET" ]; then
  OS="$(uname -s)"
  ARCH="$(uname -m)"
  case "$OS:$ARCH" in
    Linux:x86_64) TARGET="x86_64-unknown-linux-gnu" ;;
    Linux:aarch64|Linux:arm64) TARGET="aarch64-unknown-linux-gnu" ;;
    Darwin:x86_64) TARGET="x86_64-apple-darwin" ;;
    Darwin:arm64|Darwin:aarch64) TARGET="aarch64-apple-darwin" ;;
    *) echo "Unsupported platform $OS/$ARCH; pass --target" >&2; exit 1 ;;
  esac
fi

if [ -z "$MANIFEST" ]; then
  if [ -n "${BASE_URL:-}" ]; then
    if [ -n "$VERSION" ]; then
      MANIFEST="$BASE_URL/manifest-$VERSION.json"
    else
      MANIFEST="$BASE_URL/manifest.json"
    fi
  else
    echo "Pass --manifest URL|PATH, --base-url URL, or set ACCORDCODE_UPDATE_MANIFEST" >&2
    exit 2
  fi
fi

TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/accordcode-install.XXXXXX")"
cleanup() { rm -rf "$TMP_DIR"; }
trap cleanup EXIT INT TERM
MANIFEST_FILE="$TMP_DIR/manifest.json"

validate_url() {
  case "$1" in
    https://*) return 0 ;;
    http://127.0.0.1[:/]*) return 0 ;;
    http://localhost[:/]*) return 0 ;;
    http://\[::1\][:/]*) return 0 ;;
    *://*) echo "Insecure or unsupported URL: $1" >&2; exit 1 ;;
    *) return 0 ;;
  esac
}

case "$MANIFEST" in
  http://*|https://*)
    validate_url "$MANIFEST"
    curl -fsSL --max-time 30 --max-filesize 262144 "$MANIFEST" -o "$MANIFEST_FILE"
    ;;
  *) cp "$MANIFEST" "$MANIFEST_FILE" ;;
esac

read_manifest() {
  python3 - "$MANIFEST_FILE" "$TARGET" <<'PY'
import json, sys
path, target = sys.argv[1], sys.argv[2]
try:
    data = json.load(open(path, encoding="utf-8"))
except Exception as error:
    print(f"Invalid manifest: {error}", file=sys.stderr)
    sys.exit(1)
print(data.get("version", ""))
entry = (data.get("targets") or {}).get(target)
if not entry:
    print(f"No release target {target} in manifest", file=sys.stderr)
    sys.exit(1)
print(entry.get("url", ""))
print(entry.get("sha256", ""))
print(entry.get("size", ""))
PY
}

MANIFEST_VERSION=""
TARGET_URL=""
EXPECTED_SHA=""
EXPECTED_SIZE=""
{
  IFS= read -r MANIFEST_VERSION
  IFS= read -r TARGET_URL
  IFS= read -r EXPECTED_SHA
  IFS= read -r EXPECTED_SIZE || true
} < <(read_manifest)

validate_url "$TARGET_URL"
case "$EXPECTED_SHA" in
  *[!0-9a-fA-F]*|"") echo "Manifest sha256 is invalid" >&2; exit 1 ;;
esac
if [ "${#EXPECTED_SHA}" -ne 64 ]; then
  echo "Manifest sha256 must be 64 hex characters" >&2
  exit 1
fi

mkdir -p "$INSTALL_DIR"
STAGED="$INSTALL_DIR/.$BINARY_NAME.download.$$"
BACKUP="$INSTALL_DIR/.$BINARY_NAME.backup.$$"
TARGET_PATH="$INSTALL_DIR/$BINARY_NAME"
trap 'rm -rf "$TMP_DIR"; rm -f "$STAGED"' EXIT INT TERM

case "$TARGET_URL" in
  http://*|https://*)
    curl -fsSL --max-time 120 --max-filesize 134217728 "$TARGET_URL" -o "$STAGED"
    ;;
  file://*) cp "${TARGET_URL#file://}" "$STAGED" ;;
  *) cp "$TARGET_URL" "$STAGED" ;;
esac

if [ -n "$EXPECTED_SIZE" ] && [ "$(wc -c < "$STAGED" | tr -d ' ')" != "$EXPECTED_SIZE" ]; then
  echo "Downloaded binary size mismatch" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL_SHA="$(sha256sum "$STAGED" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL_SHA="$(shasum -a 256 "$STAGED" | awk '{print $1}')"
elif command -v openssl >/dev/null 2>&1; then
  ACTUAL_SHA="$(openssl dgst -sha256 "$STAGED" | awk '{print $NF}')"
else
  echo "No SHA-256 tool found (sha256sum, shasum or openssl)" >&2
  exit 1
fi

if [ "$(printf '%s' "$ACTUAL_SHA" | tr 'A-F' 'a-f')" != "$(printf '%s' "$EXPECTED_SHA" | tr 'A-F' 'a-f')" ]; then
  echo "SHA-256 mismatch; existing binary left unchanged" >&2
  exit 1
fi

chmod 755 "$STAGED"
EXISTED=0
if [ -e "$TARGET_PATH" ] || [ -L "$TARGET_PATH" ]; then
  if [ -L "$TARGET_PATH" ] || [ ! -f "$TARGET_PATH" ]; then
    echo "Refusing to replace non-regular or symlinked $TARGET_PATH" >&2
    exit 1
  fi
  EXISTED=1
  if ! mv "$TARGET_PATH" "$BACKUP"; then
    echo "Cannot create backup of existing binary" >&2
    exit 1
  fi
fi

if ! mv "$STAGED" "$TARGET_PATH"; then
  if [ "$EXISTED" = "1" ]; then mv "$BACKUP" "$TARGET_PATH" || true; fi
  echo "Cannot install binary; previous version restored" >&2
  exit 1
fi
if [ "$EXISTED" = "1" ]; then rm -f "$BACKUP"; fi
echo "Installed AccordCode $MANIFEST_VERSION ($TARGET) to $TARGET_PATH"
