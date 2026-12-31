#!/usr/bin/env bash
# AccordCode Linux installer/updater. Installs the verified prebuilt desktop
# + CLI by default, with explicit source and local bundle modes. No user data is changed.
set -euo pipefail

# Stage a matched CLI and desktop generation from a verified bundle or from
# explicitly requested source. Release manifests remain a legacy CLI-only route.
source_install() (
  set -euo pipefail
  umask 077
  local bundle="" source="" ref="main" ref_set=0 cli_only=0 expected_version=""
  local bin_dir="${ACCORDCODE_INSTALL_DIR:-$HOME/.local/bin}"
  local app_dir="${XDG_DATA_HOME:-$HOME/.local/share}/accordcode-app"
  local menu_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --bundle|--source|--ref|--version|--dir|--app-dir)
        if [ "$#" -lt 2 ] || [ -z "$2" ] || [[ "$2" == --* ]]; then
          echo "Missing value for $1" >&2; exit 2
        fi ;;
    esac
    case "$1" in
      --bundle) bundle="$2"; shift 2 ;;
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
  local required=(python3 git cargo)
  if [ -n "$bundle" ]; then
    [ -z "$source" ] && [ "$ref_set" = 0 ] || { echo "Conflicting installation sources" >&2; exit 2; }
    required=(python3)
  fi
  for cmd in "${required[@]}"; do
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
paths = [os.path.abspath(os.path.expanduser(value)) for value in sys.argv[1:]]
for path in paths:
    if any(ord(c) < 32 or ord(c) == 127 for c in path):
        raise SystemExit("Invalid installation path")
bin_dir, app_dir, menu_dir = map(os.path.realpath, paths)
# Never allow a launcher update to modify a stored generation or the
# installation transaction itself. Ordinary symlinked user-paths still work.
for launcher_dir in (bin_dir, menu_dir):
    if os.path.commonpath((launcher_dir, app_dir)) == app_dir:
        raise SystemExit("Launcher directory must be outside generation storage")
for path in paths:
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
  if [ -n "$bundle" ]; then
    work="$(mktemp -d "$app_dir/.checkout.XXXXXX")"
    # Verify a complete, exact file manifest before running the engine. A
    # local bundle is trusted by the user, but malformed/partial checksums
    # and symlinked members must never bypass the integrity checks.
    python3 - "$bundle" "$work" <<'PYBUNDLE'
import hashlib, pathlib, re, shutil, stat, sys
root, out = map(pathlib.Path, sys.argv[1:])
required = {"accordcode", "revision", "Cargo.toml", "desktop/desktop.py",
    "desktop/native_clients.py", "desktop/native_rpc.py", "desktop/update_check.py",
    "assets/accordcode-logo.png", "assets/accordcode-logo.svg", "scripts/install.sh"}
for directory in ("desktop", "assets", "scripts"):
    if not stat.S_ISDIR((root / directory).lstat().st_mode):
        raise SystemExit("Invalid bundle directory: " + directory)
sums = root / "SHA256SUMS"
meta = sums.lstat()
if not stat.S_ISREG(meta.st_mode) or not 0 < meta.st_size <= 4096:
    raise SystemExit("Invalid bundle checksum manifest")
hashes = {}
for line in sums.read_text(encoding="ascii").splitlines():
    match = re.fullmatch(r"([0-9a-f]{64})  (.+)", line)
    if not match or match[2] not in required or match[2] in hashes:
        raise SystemExit("Invalid or duplicate bundle checksum")
    hashes[match[2]] = match[1]
if set(hashes) != required:
    raise SystemExit("Incomplete bundle checksum manifest")
total = 0
for rel, expected in hashes.items():
    source = root / rel
    meta = source.lstat()
    if not stat.S_ISREG(meta.st_mode):
        raise SystemExit("Invalid bundle member: " + rel)
    total += meta.st_size
    if total > 268435456:
        raise SystemExit("Expanded bundle exceeds limit")
    dest = out / rel
    dest.parent.mkdir(parents=True, exist_ok=True)
    with source.open("rb") as src, dest.open("xb") as dst:
        shutil.copyfileobj(src, dst)
    with dest.open("rb") as data:
        if hashlib.file_digest(data, "sha256").hexdigest() != expected:
            raise SystemExit("SHA-256 mismatch; existing installation unchanged: " + rel)
    dest.chmod(0o700 if rel == "accordcode" else 0o600)
PYBUNDLE
    ref="$(cat "$work/revision")"
    [[ "$ref" =~ ^[0-9a-f]{40}$ ]] || { echo "Invalid bundle revision" >&2; exit 1; }
  elif [ -n "$source" ]; then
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
  local built="$work/accordcode"
  if [ -z "$bundle" ]; then
    echo "Building AccordCode $version at $ref"
    (cd "$work" && cargo build --release --locked --bin accordcode --target-dir "$work/build")
    built="$work/build/release/accordcode"
  fi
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
    desktop_ver="$(env -u ACCORDCODE_BIN /usr/bin/python3 -I -B "$stage/desktop/desktop.py" --version)"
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
import filecmp, os, pathlib, shutil, signal, stat, sys, uuid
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
def desktop_value(value):
    # The Desktop Entry string-value layer is decoded before Exec quoting.
    return value.replace(chr(92), chr(92) * 2)

def desktop_arg(path):
    # Desktop Entry Exec quoting and field-code percent escaping.
    value = str(path).replace("%", "%%")
    for char in (chr(92), chr(34), chr(96), chr(36)):
        value = value.replace(char, chr(92) + char)
    return desktop_value('"' + value + '"')

paths = {bindir / "accordcode": current / "accordcode"}
if cli_only == "0":
    menu.mkdir(parents=True, exist_ok=True)
    paths[bindir / "accordcode-desktop"] = current / "desktop/desktop.py"
    paths[menu / "accordcode.desktop"] = None
for path in paths:
    if path.exists() and not (path.is_file() or path.is_symlink()):
        raise SystemExit(f"Refusing to replace non-file launcher: {path}")
menu_text = ("[Desktop Entry]\nType=Application\nName=AccordCode\n"
             "Comment=Local coding agent\nExec=" + desktop_arg(bindir / "accordcode-desktop") +
             "\nIcon=" + desktop_value(str(current / "assets/accordcode-logo.svg")) +
             "\nTerminal=false\nCategories=Development;\nStartupWMClass=accordcode\n")

def same_install():
    if not current.is_dir():
        return False
    for staged_file in staging.rglob("*"):
        if not staged_file.is_file():
            continue
        installed = current / staged_file.relative_to(staging)
        if not installed.is_file() or installed.is_symlink():
            return False
        if stat.S_IMODE(installed.stat().st_mode) != stat.S_IMODE(staged_file.stat().st_mode):
            return False
        if not filecmp.cmp(staged_file, installed, shallow=False):
            return False
    for path, target in paths.items():
        if target is not None:
            if not path.is_symlink() or os.readlink(path) != str(target):
                return False
        elif (not path.is_file() or path.is_symlink()
              or path.read_bytes() != menu_text.encode("utf-8")):
            return False
    return True

# An identical reinstall should not consume an extra generation. A different
# immutable revision or damaged/missing desired file still stages a fresh one.
if same_install():
    shutil.rmtree(staging)
    print(f"Already installed: {version} ({revision})")
    print(f"Current generation: {current.resolve()}")
    raise SystemExit(0)

backups = app / "backups" / uid
backups.mkdir(parents=True)
changes = []
old_current = os.readlink(current) if current.is_symlink() else None
def interrupted(*_):
    raise InterruptedError("Installation interrupted")
signal.signal(signal.SIGTERM, interrupted)
signal.signal(signal.SIGINT, interrupted)
try:
    os.replace(staging, generation)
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
                temp.write_text(menu_text, encoding="utf-8")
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
    if generation.is_dir():
        shutil.rmtree(generation)
    if backups.is_dir():
        shutil.rmtree(backups)
    raise
print(f"Installed CLI{' and desktop' if cli_only == '0' else ''}: {version} ({revision})")
print(f"Current generation: {generation}")
if any(backups.iterdir()):
    print(f"Existing launchers backed up: {backups}")
PYINSTALL
  stage=""
  if [ "$cli_only" = 0 ]; then
    echo "Installed commands: $bin_dir/accordcode and $bin_dir/accordcode-desktop"
    echo "Fully quit existing AccordCode desktop windows/tray before starting the new version."
  else
    echo "Installed command: $bin_dir/accordcode"
  fi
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

# Default raw installation. HTTPS downloads are integrity checked before
# extracting; do not run downloaded scripts or change the installed generation
# until the complete matched bundle has passed validation.
remote_install() (
  set -euo pipefail
  umask 077
  if [ "$(id -u)" = 0 ]; then
    echo "Run as your normal desktop user, not root." >&2; exit 1
  fi
  [ "$(uname -s):$(uname -m)" = "Linux:x86_64" ] || {
    echo "Prebuilt installer supports Linux x86_64; use --source or --ref for other platforms." >&2
    exit 1
  }
  for cmd in curl python3 sha256sum; do
    command -v "$cmd" >/dev/null || { echo "Required tool missing: $cmd" >&2; exit 1; }
  done
  local base="https://github.com/erskrayy/accordcode/releases/latest/download"
  # --version is a constraint on the selected release, not an instruction
  # to accept whatever version happens to be inside its archive.
  local requested="" args=("$@")
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --version|--dir|--app-dir)
        if [ "$#" -lt 2 ] || [ -z "$2" ] || [[ "$2" == --* ]]; then
          echo "Missing value for $1" >&2; exit 2
        fi
        if [ "$1" = --version ]; then
          [ -z "$requested" ] || { echo "Duplicate --version" >&2; exit 2; }
          requested="$2"
          [[ "$requested" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
            echo "Invalid requested release version" >&2; exit 2;
          }
        fi
        shift 2 ;;
      --cli-only) shift ;;
      *) echo "Unknown installer option: $1" >&2; exit 2 ;;
    esac
  done
  local tmp
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/accordcode-release.XXXXXX")"
  trap 'rm -rf -- "$tmp"' EXIT
  trap 'exit 130' INT
  trap 'exit 143' TERM
  local manifest="$tmp/manifest.json" archive="$tmp/bundle.tar.gz"
  curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --retry 2 --connect-timeout 15 --max-time 60 --max-filesize 65536 \
    "$base/linux-install-manifest.json" -o "$manifest"
  local fields version revision name digest size
  fields="$(python3 - "$manifest" <<'PYMANIFEST'
import json, re, sys
with open(sys.argv[1], encoding="utf-8") as f:
    m = json.load(f)
if (type(m.get("schema")) is not int or m["schema"] != 1
    or type(m.get("release_epoch", 1)) is not int or m.get("release_epoch", 1) != 1
    or m.get("platform") != "linux-x86_64"
    or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", str(m.get("version", "")))
    or not re.fullmatch(r"[0-9a-f]{40}", str(m.get("revision", "")))
    or not re.fullmatch(r"[0-9a-f]{64}", str(m.get("sha256", "")))
    or type(m.get("size")) is not int or not 0 < m["size"] <= 134217728):
    raise SystemExit("Invalid Linux release manifest")
expected = f'AccordCode-{m["version"]}-linux-x86_64.tar.gz'
if m.get("file") != expected:
    raise SystemExit("Invalid Linux bundle name")
print(m["version"], m["revision"], m["file"], m["sha256"], m["size"])
PYMANIFEST
)"
  read -r version revision name digest size <<< "$fields"
  if [ -n "$requested" ] && [ "$version" != "$requested" ]; then
    echo "Latest release $version does not match requested $requested. Existing install unchanged." >&2; exit 1
  fi
  echo "Downloading AccordCode $version ($revision)"
  curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --retry 2 --connect-timeout 15 --max-time 300 --max-filesize 134217728 \
    "$base/$name" -o "$archive"
  [ "$(wc -c < "$archive" | tr -d ' ')" = "$size" ] || {
    echo "Release download size mismatch; existing installation unchanged." >&2; exit 1;
  }
  printf '%s  %s\n' "$digest" "$archive" | sha256sum --strict --quiet -c -
  # Tar is data, never execute its installer. Restrict extraction to the exact
  # files required by the existing transactional source_install routine.
  python3 - "$archive" "$tmp" "$name" "$revision" "$version" <<'PYUNPACK'
import pathlib, shutil, sys, tarfile
archive, target, name, rev, version = sys.argv[1:]
root = name[:-len(".tar.gz")]
required = {"accordcode", "revision", "Cargo.toml", "desktop/desktop.py",
    "desktop/native_clients.py", "desktop/native_rpc.py", "desktop/update_check.py",
    "assets/accordcode-logo.png", "assets/accordcode-logo.svg", "scripts/install.sh",
    "SHA256SUMS"}
allowed = required | {"install.sh", "LICENSE"}
dirs = {"", "desktop", "assets", "scripts"}
seen = set()
total = 0
out = pathlib.Path(target) / "bundle"
out.mkdir()
with tarfile.open(archive, "r:gz") as t:
    for m in t:
        if m.name == root or m.name == root + "/":
            if not m.isdir(): raise SystemExit("Invalid bundle root")
            continue
        if not m.name.startswith(root + "/"):
            raise SystemExit("Unexpected archive path")
        rel = m.name[len(root) + 1:].rstrip("/")
        if m.isdir() and rel in dirs:
            continue
        if not m.isfile() or rel not in allowed or rel in seen:
            raise SystemExit("Unexpected archive member: " + rel)
        total += m.size
        if total > 268435456:
            raise SystemExit("Expanded bundle exceeds limit")
        seen.add(rel)
        dest = out / rel
        dest.parent.mkdir(parents=True, exist_ok=True)
        with t.extractfile(m) as src, dest.open("xb") as dst:
            shutil.copyfileobj(src, dst)
        dest.chmod(0o700 if rel == "accordcode" else 0o600)
if not required <= seen:
    raise SystemExit("Incomplete Linux release bundle")
if (out / "revision").read_text().strip() != rev:
    raise SystemExit("Release revision mismatch")
PYUNPACK
  source_install --bundle "$tmp/bundle" --version "$version" "${args[@]}"
)

if [ "${1:-}" = "--help" ] || [ "${1:-}" = "-h" ]; then
  cat <<'USAGE_SOURCE'
AccordCode installer/updater (Linux desktop + CLI; no root)
Default: download and install the verified official prebuilt Linux CLI + desktop.
  --ref COMMIT|main|VERSION  Build an explicitly selected official Git revision.
  --bundle PATH               Install a trusted local Linux bundle offline.
  --source PATH               Build exact committed files from local checkout.
  --version VERSION           Require matching source version.
  --dir DIR                   Launcher directory (default ~/.local/bin).
  --app-dir DIR               Generation storage (default XDG_DATA_HOME/accordcode-app).
  --cli-only                  Install CLI only (cannot overwrite matched desktop).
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
if [ "${1:-}" = --bundle ]; then legacy=0; fi
if [ "$legacy" = 0 ]; then
  explicit_source=0
  for arg in "$@"; do
    case "$arg" in --bundle|--source|--ref) explicit_source=1 ;; esac
  done
  if [ "$explicit_source" = 1 ]; then
    source_install "$@"
  else
    remote_install "$@"
  fi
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
  {"release_epoch":1,"version":"0.0.1","targets":{"<triple>":{"url":"https://...","sha256":"...","size":123}}}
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
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
MANIFEST_FILE="$TMP_DIR/manifest.json"

validate_url() {
  python3 - "$1" <<'PYURL'
import ipaddress, sys, urllib.parse
raw = sys.argv[1]
if not raw or any(ord(c) < 32 or ord(c) == 127 for c in raw):
    raise SystemExit("Empty or invalid release URL")
# Explicit local paths are retained for offline legacy testing.
if "://" not in raw:
    raise SystemExit(0)
try:
    url = urllib.parse.urlsplit(raw)
    host = url.hostname
    if url.username is not None or url.password is not None or not host:
        raise ValueError
    # Accessing port validates the actual authority, not a string prefix.
    _ = url.port
    if url.scheme == "https":
        raise SystemExit(0)
    if url.scheme == "http":
        if host.lower() == "localhost" or ipaddress.ip_address(host).is_loopback:
            raise SystemExit(0)
except ValueError:
    pass
raise SystemExit("Insecure or unsupported release URL")
PYURL
}

# HTTPS redirects cannot downgrade to HTTP. Explicit loopback HTTP fixtures
# are deliberately not allowed to redirect to a different authority.
download_legacy() {
  local url="$1" destination="$2" seconds="$3" limit="$4"
  case "$url" in
    https://*) curl -fsSL --proto '=https' --proto-redir '=https' --max-time "$seconds" --max-filesize "$limit" "$url" -o "$destination" ;;
    http://*) curl -fsSL --proto '=http' --proto-redir '=http' --max-redirs 0 --max-time "$seconds" --max-filesize "$limit" "$url" -o "$destination" ;;
    *) echo "Unsupported release download URL" >&2; exit 1 ;;
  esac
}

case "$MANIFEST" in
  http://*|https://*)
    validate_url "$MANIFEST"
    download_legacy "$MANIFEST" "$MANIFEST_FILE" 30 262144
    ;;
  *) cp -- "$MANIFEST" "$MANIFEST_FILE" ;;
esac

read_manifest() {
  python3 - "$MANIFEST_FILE" "$TARGET" <<'PYMAN'
import json, pathlib, re, sys
path, target = pathlib.Path(sys.argv[1]), sys.argv[2]
try:
    if not path.is_file() or path.stat().st_size > 262144:
        raise ValueError("manifest too large or not a file")
    data = json.loads(path.read_text(encoding="utf-8"))
    version = data["version"]
    if not isinstance(version, str) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:[-.][A-Za-z0-9.-]+)?", version):
        raise ValueError("invalid version")
    if type(data.get("release_epoch", 1)) is not int or data.get("release_epoch", 1) != 1:
        raise ValueError("unsupported release epoch")
    entry = data["targets"][target]
    url, digest, size = entry["url"], entry["sha256"], entry.get("size", "")
    if not isinstance(url, str) or not url or any(ord(c) < 32 or ord(c) == 127 for c in url):
        raise ValueError("invalid URL")
    if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", digest):
        raise ValueError("invalid checksum")
    if size != "" and (type(size) is not int or not 0 < size <= 134217728):
        raise ValueError("invalid artifact size")
    print(version)
    print(url)
    print(digest)
    print(size)
except (TypeError, KeyError, ValueError, OSError) as error:
    print(f"Invalid manifest: {error}", file=sys.stderr)
    sys.exit(1)
PYMAN
}

MANIFEST_FIELDS="$(read_manifest)"
{
  IFS= read -r MANIFEST_VERSION
  IFS= read -r TARGET_URL
  IFS= read -r EXPECTED_SHA
  IFS= read -r EXPECTED_SIZE || true
} <<< "$MANIFEST_FIELDS"

validate_url "$TARGET_URL"
case "$EXPECTED_SHA" in
  *[!0-9a-fA-F]*|"") echo "Manifest sha256 is invalid" >&2; exit 1 ;;
esac
if [ "${#EXPECTED_SHA}" -ne 64 ]; then
  echo "Manifest sha256 must be 64 hex characters" >&2
  exit 1
fi

mkdir -p -- "$INSTALL_DIR"
TARGET_PATH="$INSTALL_DIR/$BINARY_NAME"
# A private staging directory prevents predictable-name symlink attacks.
STAGE_DIR="$(mktemp -d "$INSTALL_DIR/.accordcode-install.XXXXXX")"
STAGED="$STAGE_DIR/$BINARY_NAME"
LOCK="$INSTALL_DIR/.accordcode-install-lock"
cleanup_legacy() { rm -rf -- "$TMP_DIR" "$STAGE_DIR"; }
trap cleanup_legacy EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
if [ -L "$TARGET_PATH" ] || { [ -e "$TARGET_PATH" ] && [ ! -f "$TARGET_PATH" ]; }; then
  echo "Refusing to replace non-regular or symlinked $TARGET_PATH. Update matched installs together." >&2
  exit 1
fi

case "$TARGET_URL" in
  http://*|https://*)
    download_legacy "$TARGET_URL" "$STAGED" 120 134217728
    ;;
  *) cp -- "$TARGET_URL" "$STAGED" ;;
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
# Keep the existing binary in place until the atomic rename succeeds.
# The same directory (and filesystem) is used for both paths.
if ! mkdir -- "$LOCK"; then
  echo "Another standalone installation is active (or a stale lock exists)." >&2; exit 1
fi
trap 'cleanup_legacy; rmdir -- "$LOCK" 2>/dev/null || true' EXIT
if [ -L "$TARGET_PATH" ] || { [ -e "$TARGET_PATH" ] && [ ! -f "$TARGET_PATH" ]; }; then
  echo "Refusing to replace non-regular or symlinked $TARGET_PATH" >&2; exit 1
fi
python3 - "$STAGED" "$TARGET_PATH" <<'PYCOMMIT'
import os, sys
os.replace(sys.argv[1], sys.argv[2])
PYCOMMIT
echo "Installed AccordCode $MANIFEST_VERSION ($TARGET) to $TARGET_PATH"
