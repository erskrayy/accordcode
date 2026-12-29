#!/usr/bin/env bash
# AccordCode Linux installer/updater. Builds complete matched source
# generations by default. Explicit manifest mode retains the legacy
# SHA-256 checked CLI installer for Linux/macOS. No user data is changed.
set -euo pipefail

# Without an explicit manifest, build the matched CLI and desktop from the
# official source. Release manifests remain an opt-in CLI-only legacy route.
source_install() (
  set -euo pipefail
  umask 077
  local source="" ref="main" ref_set=0 cli_only=0 expected_version=""
  local bin_dir="${ACCORDCODE_INSTALL_DIR:-$HOME/.local/bin}"
  local app_dir="${XDG_DATA_HOME:-$HOME/.local/share}/accordcode-app"
  local menu_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --source) source="$2"; shift 2 ;;
      --ref) ref="$2"; ref_set=1; shift 2 ;;
      --version) expected_version="$2"; shift 2 ;;
      --dir) bin_dir="$2"; shift 2 ;;
      --app-dir) app_dir="$2"; shift 2 ;;
      --cli-only) cli_only=1; shift ;;
      --help|-h) return 0 ;;
      *) echo "Unknown source installation option: $1" >&2; exit 2 ;;
    esac
  done
  if [ "$(id -u)" = 0 ]; then
    echo "Run as your normal desktop user, not root." >&2; exit 1
  fi
  local pacman_managed=0
  if [ -f /usr/lib/accordcode/install-method ] &&
     [ "$(cat /usr/lib/accordcode/install-method)" = pacman ]; then
    pacman_managed=1
  elif command -v pacman >/dev/null && pacman -Q accordcode-desktop >/dev/null 2>&1; then
    pacman_managed=1
  fi
  if [ "$pacman_managed" = 1 ] && [ "${ACCORDCODE_ALLOW_PARALLEL_INSTALL:-0}" != 1 ]; then
    echo "AccordCode is managed by pacman. Update accordcode-desktop through your AUR helper or makepkg -si." >&2
    echo "For an intentional separate per-user installation set ACCORDCODE_ALLOW_PARALLEL_INSTALL=1." >&2
    exit 1
  fi
  for cmd in python3 git cargo; do
    command -v "$cmd" >/dev/null || { echo "Required tool missing: $cmd" >&2; exit 1; }
  done
  if [ "$cli_only" = 0 ]; then
    [ "$(uname -s)" = Linux ] || { echo "Desktop is Linux-only; pass --cli-only." >&2; exit 1; }
    if ! /usr/bin/python3 -I -c 'import gi; gi.require_version("Gtk","3.0"); gi.require_version("WebKit2","4.1"); gi.require_version("AyatanaAppIndicator3","0.1"); from gi.repository import Gtk, WebKit2, AyatanaAppIndicator3' >/dev/null 2>&1; then
      echo "Missing GTK/WebKit desktop dependencies. On Arch install python-gobject gtk3 webkit2gtk-4.1 libayatana-appindicator; also install libsecret and an unlocked Secret Service." >&2
      exit 1
    fi
  fi
  # Resolve output roots before installing links; never derive them from the
  # Git checkout. Refuse unsafe/control-character paths in desktop menu files.
  local roots
  roots="$(python3 - "$bin_dir" "$app_dir" "$menu_dir" <<'PYROOTS'
import os, sys
for value in sys.argv[1:]:
    path = os.path.abspath(os.path.expanduser(value))
    if any(ord(c) < 32 or ord(c) == 127 for c in path):
        raise SystemExit("Invalid installation path")
    print(path)
PYROOTS
)"
  bin_dir="$(printf '%s\n' "$roots" | sed -n '1p')"
  app_dir="$(printf '%s\n' "$roots" | sed -n '2p')"
  menu_dir="$(printf '%s\n' "$roots" | sed -n '3p')"
  if [ "$cli_only" = 1 ] && [ -e "$app_dir/current/desktop/desktop.py" ]; then
    echo "This install has a desktop. Update both together instead of --cli-only." >&2; exit 1
  fi
  mkdir -p -- "$bin_dir" "$app_dir/releases"
  local lock="$app_dir/.install-lock"
  if ! mkdir -- "$lock"; then
    echo "Another installation is active (or a stale $lock exists). No files changed." >&2; exit 1
  fi
  local work="" stage=""
  cleanup_source() {
    [ -z "$work" ] || rm -rf -- "$work"
    [ -z "$stage" ] || rm -rf -- "$stage"
    rmdir -- "$lock" 2>/dev/null || true
  }
  trap cleanup_source EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  if [ -n "$source" ]; then
    [ "$ref_set" = 0 ] || { echo "Use --source or --ref, not both" >&2; exit 2; }
    source="$(cd -- "$source" && pwd -P)"
    git -C "$source" diff --quiet --ignore-submodules -- &&
      git -C "$source" diff --cached --quiet --ignore-submodules -- ||
      { echo "Refusing dirty checkout; commit changes before installing." >&2; exit 1; }
    # Build from tracked immutable files, not stray or untracked overrides.
    ref="$(git -C "$source" rev-parse HEAD)"
    work="$(mktemp -d "$app_dir/.checkout.XXXXXX")"
    git -C "$source" archive --format=tar "$ref" | tar -xf - -C "$work"
  else
    [[ "$ref" == main || "$ref" =~ ^[0-9a-fA-F]{40}$ || "$ref" =~ ^v?[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.-]+)?$ ]] ||
      { echo "Pass main, a full commit hash or a version tag as --ref" >&2; exit 2; }
    work="$(mktemp -d "$app_dir/.checkout.XXXXXX")"
    git -C "$work" init -q
    git -C "$work" -c protocol.file.allow=never -c http.sslVerify=true -c core.hooksPath=/dev/null fetch --depth=1 -- https://github.com/erskrayy/accordcode.git "$ref"
    ref="$(git -C "$work" rev-parse FETCH_HEAD)"
    git -C "$work" -c core.hooksPath=/dev/null checkout -q --detach "$ref"
  fi
  local version
  version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$work/Cargo.toml" | head -n 1)"
  [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([.-][A-Za-z0-9.-]+)?$ ]] || { echo "Invalid source version" >&2; exit 1; }
  if [ -n "$expected_version" ] && [ "$version" != "$expected_version" ]; then
    echo "Source version $version does not match requested $expected_version" >&2; exit 1
  fi
  echo "Building AccordCode $version at $ref (locked official source; no release bundle required)."
  # Cargo builds the trusted official project and locked dependencies; no
  # downloaded shell installers, lifecycle package scripts or arbitrary URLs.
  (cd "$work" && cargo build --release --locked --bin accordcode --target-dir "$app_dir/build")
  local built="$app_dir/build/release/accordcode"
  local reported
  reported="$( "$built" --version )"
  [[ "$reported" == "accordcode $version" || "$reported" == "accordcode $version ("*")" || "$reported" == "AccordCode $version" ]] ||
    { echo "Built engine version mismatch: $reported" >&2; exit 1; }
  stage="$(mktemp -d "$app_dir/releases/.stage.XXXXXX")"
  install -m755 "$built" "$stage/accordcode"
  printf '%s\n' "$ref" > "$stage/revision"
  printf '%s\n' "$version" > "$stage/version"
  if [ "$cli_only" = 0 ]; then
    install -Dm755 "$work/desktop/desktop.py" "$stage/desktop/desktop.py"
    install -m644 "$work/desktop/native_clients.py" "$work/desktop/native_rpc.py" "$work/desktop/update_check.py" "$stage/desktop/"
    install -Dm644 "$work/assets/accordcode-logo.png" "$stage/assets/accordcode-logo.png"
    install -Dm644 "$work/assets/accordcode-logo.svg" "$stage/assets/accordcode-logo.svg"
    local desktop_ver
    desktop_ver="$(env -u ACCORDCODE_BIN /usr/bin/python3 -I "$stage/desktop/desktop.py" --version)"
    [[ "$desktop_ver" == *"$version"* && "$desktop_ver" == *"$ref"* ]] ||
      { echo "Matching desktop version check failed" >&2; exit 1; }
  elif [ -e "$app_dir/current/desktop/desktop.py" ]; then
    # A CLI-only update must never break an already installed desktop.
    echo "This install has a desktop. Update both together instead of --cli-only." >&2; exit 1
  fi

  # Switch a single current symlink atomically after staging and validating
  # all files. Existing launchers point through current on future updates.
  # First-time migration backs up preexisting entry points and rolls back
  # touched paths on any exception; it never touches the user's data store.
  python3 - "$app_dir" "$bin_dir" "$menu_dir" "$stage" "$version" "$ref" "$cli_only" <<'PYINSTALL'
import os, pathlib, shutil, signal, sys, uuid
app, bindir, menu, staging = map(pathlib.Path, sys.argv[1:5])
version, revision, cli_only = sys.argv[5:]
uid = uuid.uuid4().hex[:10]
generation = app / "releases" / f"{version}-{revision[:12]}-{uid}"
current = app / "current"
if current.exists() or current.is_symlink():
    if not current.is_symlink() or current.resolve().parent != (app / "releases").resolve():
        raise SystemExit("Refusing to replace an unmanaged current pointer")
def replace_link(path, destination):
    temp = path.parent / (f".accordcode-new-{uid}-{path.name}")
    try:
        temp.symlink_to(destination)
        os.replace(temp, path)
    finally:
        if temp.is_symlink():
            temp.unlink()
def desktop_arg(path):
    # Desktop Entry Exec quoting, including field-code percent escaping.
    value = str(path).replace("%", "%%")
    for char in (chr(92), chr(34), chr(96), chr(36)):
        value = value.replace(char, "\\" + char)
    return '"' + value + '"'

paths = {bindir / "accordcode": current / "accordcode"}
if cli_only == "0":
    menu.mkdir(parents=True, exist_ok=True)
    paths[bindir / "accordcode-desktop"] = current / "desktop/desktop.py"
    paths[menu / "accordcode.desktop"] = None
for path in paths:
    if path.exists() and not (path.is_file() or path.is_symlink()):
        raise SystemExit(f"Refusing to replace non-file launcher: {path}")
backups = app / "backups" / uid
backups.mkdir(parents=True)
changes = []
old_current = os.readlink(current) if current.is_symlink() else None
os.replace(staging, generation)
def interrupted(*_):
    raise InterruptedError("Installation interrupted")
signal.signal(signal.SIGTERM, interrupted)
signal.signal(signal.SIGINT, interrupted)
try:
    for path, target in paths.items():
        if target and path.is_symlink() and os.readlink(path) == str(target):
            continue
        saved = None
        if path.exists() or path.is_symlink():
            saved = backups / path.name
            if path.is_symlink():
                saved.symlink_to(os.readlink(path))
            else:
                shutil.copy2(path, saved)
        changes.append((path, saved))
        if target:
            replace_link(path, target)
        else:
            temp = path.parent / f".accordcode-new-{uid}.desktop"
            try:
                text = ("[Desktop Entry]\nType=Application\nName=AccordCode\n"
                        "Comment=Local coding agent and Council\nExec=" + desktop_arg(bindir / "accordcode-desktop") +
                        "\nIcon=" + str(current / "assets/accordcode-logo.svg") +
                        "\nTerminal=false\nCategories=Development;\nStartupWMClass=accordcode\n")
                temp.write_text(text, encoding="utf-8")
                temp.chmod(0o644)
                os.replace(temp, path)
            finally:
                if temp.exists():
                    temp.unlink()
    replace_link(current, generation)
except BaseException:
    for path, backup in reversed(changes):
        if backup is None:
            if path.exists() or path.is_symlink():
                path.unlink()
        elif backup.is_symlink():
            replace_link(path, os.readlink(backup))
        else:
            temp = path.with_name(f".accordcode-rollback-{uid}")
            shutil.copy2(backup, temp)
            os.replace(temp, path)
    if current.is_symlink() and current.resolve() == generation.resolve():
        if old_current is None:
            current.unlink()
        else:
            replace_link(current, old_current)
    raise
print(f"Installed CLI{' and desktop' if cli_only == '0' else ''}: {version} ({revision})")
print(f"Current generation: {generation}")
if any(backups.iterdir()):
    print(f"Existing launchers backed up: {backups}")
PYINSTALL
  stage=""
  echo "Installed commands: $bin_dir/accordcode and (Linux desktop) $bin_dir/accordcode-desktop"
  echo "Fully quit existing AccordCode desktop windows/tray before starting the new version."
  local resolved
  resolved="$(command -v accordcode || true)"
  if [ "$resolved" != "$bin_dir/accordcode" ]; then
    echo "PATH currently resolves accordcode to ${resolved:-nothing}; run $bin_dir/accordcode or put $bin_dir first in PATH."
  fi
  if [ "$cli_only" = 0 ]; then
    resolved="$(command -v accordcode-desktop || true)"
    if [ "$resolved" != "$bin_dir/accordcode-desktop" ]; then
      echo "Use $bin_dir/accordcode-desktop to avoid an older system/Cargo launcher."
    fi
  fi
)

if [ "${1:-}" = "--help" ] || [ "${1:-}" = "-h" ]; then
  cat <<'USAGE_SOURCE'
AccordCode installer/updater (Linux desktop + CLI; no root)
Default: build the official main branch from locked source and install both.
  --ref COMMIT|main|VERSION  Choose official Git revision (default main).
  --source PATH               Build exact committed files from local checkout.
  --version VERSION           Require matching source version.
  --dir DIR                   Launcher directory (default ~/.local/bin).
  --app-dir DIR               Generation storage (default XDG_DATA_HOME/accordcode-app).
  --cli-only                  Build CLI only (cannot overwrite matched desktop).
  --manifest URL|PATH         Legacy explicit CLI-only verified-digest install.
  --base-url URL              Legacy explicit CLI-only manifest base URL.
USAGE_SOURCE
  exit 0
fi

legacy=0
if [ -n "${ACCORDCODE_UPDATE_MANIFEST:-}" ]; then legacy=1; fi
for arg in "$@"; do
  case "$arg" in --manifest|--base-url|--target) legacy=1 ;; esac
done
if [ "$legacy" = 0 ]; then
  source_install "$@"
  exit $?
fi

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
