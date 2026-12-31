#!/usr/bin/env bash
# Explicitly run in Termux to install/update the official private Linux VM tooling.
# Never requests broad storage, root or Android external-command permission.
set -euo pipefail
umask 077

auto=false
case "${1:-}" in
  "") ;;
  --setup-and-start) auto=true; shift ;;
  --help|-h)
    echo "Usage: bootstrap.sh [--setup-and-start]"
    echo "Use --setup-and-start after consenting to package downloads and the private Debian runtime."
    exit 0 ;;
  *) echo "Unknown option: $1" >&2; exit 2 ;;
esac
[[ "$#" == 0 ]] || { echo "Unknown extra arguments" >&2; exit 2; }
if $auto; then
  # piped bootstrap source is not the interactive terminal. Never consume it
  # as a keyring password or pretend background Android commands can prompt.
  if ! [[ -t 1 ]] || ! ( : </dev/tty ) 2>/dev/null; then
    echo "Open a foreground Termux terminal for setup and the guest keyring prompt." >&2
    exit 1
  fi
fi
tag="${ACCORDCODE_ANDROID_TAG:-0.0.1}"
[[ "$tag" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo "Expected a numeric release tag" >&2; exit 2; }
[[ $(id -u) != 0 && $(uname -m) == aarch64 && -n "${PREFIX:-}" ]] &&
  command -v pkg >/dev/null || { echo "Run this in non-root ARM64 Termux." >&2; exit 1; }
base="https://github.com/erskrayy/accordcode/releases/download/$tag"
echo "This installs QEMU and downloads the official AccordCode Linux runtime + Debian VM (several hundred MiB)."

packages=(python curl openssh qemu-system-aarch64-headless qemu-utils xorriso)
if $auto; then
  pkg install -y "${packages[@]}" </dev/tty
else
  pkg install "${packages[@]}"
fi
root="$HOME/.local/share/accordcode-runtime"
[[ ! -L "$root" && ! -L "$root/releases" ]] || { echo "Unmanaged runtime location; refusing replacement." >&2; exit 1; }
mkdir -p -- "$root/releases"
stage="$(mktemp -d "$root/.stage.XXXXXX")"
trap 'rm -rf -- "$stage"' EXIT
fetch() { curl --fail --show-error --silent --location --connect-timeout 30 --max-time 300 --max-filesize 67108864 --proto '=https' --proto-redir '=https' "$1" -o "$2"; }
fetch "$base/AccordCode-$tag-SHA256SUMS.txt" "$stage/SHA256SUMS.txt"
# Strictly select exactly one release runtime asset from the official hash list.
read -r digest asset < <(python3 - "$stage/SHA256SUMS.txt" <<'PY'
import re,sys
from pathlib import Path
text=Path(sys.argv[1]).read_text()
matches=re.findall(r'(?m)^([0-9a-f]{64})  (AccordCode-Linux-ARM64-[0-9]+\.[0-9]+\.[0-9]+\.tar\.gz)$',text)
if len(matches)!=1: raise SystemExit("Missing/ambiguous ARM64 runtime checksum.")
print(*matches[0])
PY
)
fetch "$base/$asset" "$stage/$asset"
printf '%s  %s\n' "$digest" "$asset" > "$stage/runtime.sha256"
(cd "$stage" && sha256sum -c runtime.sha256)
python3 - "$stage/$asset" "$stage" <<'PY'
import sys,tarfile
from pathlib import PurePosixPath
with tarfile.open(sys.argv[1], "r:gz") as archive:
    members=archive.getmembers()
    if len(members)>100 or sum(x.size for x in members)>64*1024**2:
        raise SystemExit("Unexpected runtime archive size.")
    for item in members:
        path=PurePosixPath(item.name)
        if path.is_absolute() or ".." in path.parts or not path.parts or path.parts[0]!="linux-runtime":
            raise SystemExit("Unsafe runtime archive path.")
        if not (item.isfile() or item.isdir()):
            raise SystemExit("Runtime archive must contain regular files/directories.")
    archive.extractall(sys.argv[2], members=members, filter="data")
PY
(cd "$stage/linux-runtime" && sha256sum -c SHA256SUMS)
generation="$root/releases/$tag-$digest"
if [[ ! -d "$generation" ]]; then
  # -T refuses to place the archive inside another generation if racing setup.
  mv -T -- "$stage/linux-runtime" "$generation"
else
  # Reuse only a previously verified, unchanged generation.
  python3 -I - "$stage/linux-runtime" "$generation" <<'PYVERIFY'
import sys
from pathlib import Path
left,right=map(Path,sys.argv[1:])
if right.is_symlink(): raise SystemExit("Unmanaged runtime generation.")
for expected in left.rglob("*"):
    target=right/expected.relative_to(left)
    if target.is_symlink() or (expected.is_dir() and not target.is_dir()):
        raise SystemExit("Modified runtime generation; not replacing it.")
    if expected.is_file() and (not target.is_file() or expected.read_bytes()!=target.read_bytes()):
        raise SystemExit("Modified runtime generation; not replacing it.")
PYVERIFY
fi
# One stable launcher path; never replace an unmanaged directory.
if [[ -e "$root/current" && ! -L "$root/current" ]]; then
  echo "Unmanaged runtime path; no replacement." >&2; exit 1
fi
ln -s "$generation" "$stage/current"
mv -Tf -- "$stage/current" "$root/current"
cd "$root/current"
if $auto; then
  expected="${asset#AccordCode-Linux-ARM64-}"
  expected="${expected%.tar.gz}"
  # This helper travels with bootstrap itself: it works with the existing
  # verified 1.0.0 runtime archive, without changing a historical release.
  cat > "$stage/automatic_setup.py" <<'PYAUTO'
import fcntl
import importlib.util
import os
from pathlib import Path
import re
import socket
import stat
import subprocess
import sys
import time

def progress(message):
    print(message, flush=True)

def port_open(port):
    try:
        with socket.create_connection(("127.0.0.1", port), timeout=1):
            return True
    except OSError:
        return False

def load_runtime(generation):
    spec = importlib.util.spec_from_file_location("verified_vm", generation/"vm.py")
    module = importlib.util.module_from_spec(spec)
    sys.dont_write_bytecode = True
    spec.loader.exec_module(module)
    return module

class Setup:
    EXPECTED = re.compile(r"^accordcode ([0-9]+\.[0-9]+\.[0-9]+)(?: |$)")
    def __init__(self, vm, state, generation, version):
        self.vm, self.state, self.generation, self.version = vm, state, generation, version

    def ssh(self, command, timeout=20, capture=False, check=True):
        # Identical host key, keyfile and loopback policy as the verified vm.py.
        result = subprocess.run(
            ["ssh", *self.vm.ssh_options(self.state), "-p", str(self.vm.SSH_PORT),
             "-T", "-o", "ServerAliveInterval=10", "-o", "ServerAliveCountMax=3",
             "accord@127.0.0.1", command],
            timeout=timeout, check=False, text=True, capture_output=capture)
        if capture and ("Host key verification failed" in result.stderr or
                        "REMOTE HOST IDENTIFICATION HAS CHANGED" in result.stderr):
            raise RuntimeError("Local VM host key did not match. Do not replace the key; inspect the VM.")
        if check:
            result.check_returncode()
        return result

    def check_state(self):
        # Fail closed on incomplete previous initialization instead of wiping it.
        if self.state.is_symlink() or not self.state.is_dir() or self.state.stat().st_mode & 0o077:
            raise RuntimeError("VM directory is missing or not private; refusing to change it.")
        for name in ("disk.qcow2", "seed.iso", "client", "known_hosts"):
            file = self.state/name
            if file.is_symlink() or not file.is_file():
                raise RuntimeError("VM directory incomplete; preserving it for manual inspection.")

    def boot(self):
        if not self.state.exists():
            if self.state.is_symlink():
                raise RuntimeError("Unmanaged VM path; refusing initialization.")
            self.vm.initialize(self.state)
        else:
            progress("Existing VM and project disk preserved.")
        self.check_state()
        pidfile = self.state/"qemu.pid"
        live = False
        if pidfile.exists() or pidfile.is_symlink():
            if pidfile.is_symlink() or not pidfile.is_file() or pidfile.stat().st_size > 32:
                raise RuntimeError("Invalid VM PID file; inspect it before retrying.")
            try:
                pid = int(pidfile.read_text().strip())
                if pid <= 1:
                    raise ValueError()
            except ValueError:
                raise RuntimeError("Malformed VM PID file; inspect it before retrying.")
            try:
                os.kill(pid, 0)  # existence only, never terminate a process
                live = True
            except ProcessLookupError:
                # Android may kill QEMU in the background. Only clear a proven
                # stale marker when nothing is listening on the fixed SSH port.
                if port_open(self.vm.SSH_PORT):
                    raise RuntimeError("Stale VM marker with active SSH port; inspect before retrying.")
                pidfile.unlink()
            except PermissionError:
                raise RuntimeError("VM PID belongs to another user; refusing to interfere.")
        if live or port_open(self.vm.SSH_PORT):
            progress("Reusing the running VM; checking its pinned SSH identity.")
        else:
            self.vm.require("qemu-system-aarch64")
            progress("Starting Debian VM…")
            subprocess.run(self.vm.qemu_command(self.state, 1536, self.vm.firmware()), check=True)
        deadline = time.monotonic() + 600
        progress("Waiting for Debian SSH (first boot can take several minutes)…")
        while time.monotonic() < deadline:
            try:
                if self.ssh("true", timeout=15, capture=True, check=False).returncode == 0:
                    break
            except subprocess.TimeoutExpired:
                pass
            time.sleep(5)
        else:
            raise RuntimeError("VM SSH is not ready. Your VM disk is preserved; rerun setup when boot finishes.")

    def guest_occupied(self):
        # An old SSH tunnel may have vanished while the agent remained alive
        # inside the guest. In that case do not reconfigure or replace it.
        check = "python3 -c 'import socket,sys; s=socket.socket(); s.settimeout(2); sys.exit(0 if s.connect_ex((\"127.0.0.1\",8787))==0 else 1)'"
        result = self.ssh(check, capture=True, check=False)
        if result.returncode not in (0, 1):
            raise RuntimeError("Could not check the guest API port; refusing to start a competing agent.")
        return result.returncode == 0

    def provision(self):
        progress("Waiting for Debian first-boot packages…")
        self.ssh("cloud-init status --wait", timeout=900, check=False)
        probe = " && ".join(f"test -x /usr/bin/{name}" for name in
                           ("bwrap", "secret-tool", "gnome-keyring-daemon", "dbus-run-session"))
        if self.ssh(probe, capture=True, check=False).returncode != 0:
            progress("Retrying required Debian packages, without resetting the guest…")
            packages = " ".join(self.vm.GUEST_PACKAGES)
            self.ssh("sudo apt-get update && sudo apt-get install -y --no-install-recommends " + packages,
                     timeout=900)
        self.ssh(probe + " && test -x /usr/local/bin/accordcode-vm-serve")
        progress("Debian and required tools are ready.")

    def engine(self):
        if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", self.version):
            raise RuntimeError("Invalid official engine version.")
        binary = "/home/accord/.local/bin/accordcode"
        command = f"if test -e {binary} || test -L {binary}; then {binary} --version; else echo ACCORD_ENGINE_MISSING; fi"
        found = self.ssh(command, capture=True).stdout.strip()
        if found != "ACCORD_ENGINE_MISSING":
            actual = self.EXPECTED.match(found)
            if not actual:
                raise RuntimeError("Existing engine version is unknown; refusing to replace it.")
            # Known pre-reset engines precede the 0.0.x series despite numeric ordering.
            legacy = self.version.startswith("0.0.") and actual[1] in {"0.1.5", "0.1.6", "0.1.7", "0.1.8", "0.1.9"}
            if not legacy and tuple(map(int, actual[1].split("."))) >= tuple(map(int, self.version.split("."))):
                progress("Existing engine is current or newer; keeping it.")
                return
        progress("Installing verified engine binary (project and keyring data unchanged)…")
        import secrets
        stage = "/home/accord/.local/bin/.accordcode-new-" + secrets.token_hex(12)
        source = self.generation/"accordcode-linux-aarch64"
        if source.is_symlink() or not source.is_file():
            raise RuntimeError("Verified runtime binary is missing.")
        self.ssh("mkdir -p /home/accord/.local/bin")
        try:
            subprocess.run(["scp", *self.vm.ssh_options(self.state), "-P", str(self.vm.SSH_PORT),
                            str(source), f"accord@127.0.0.1:{stage}"], check=True, timeout=300)
            self.ssh(f"chmod 700 {stage}")
            actual = self.EXPECTED.match(self.ssh(f"{stage} --version", capture=True).stdout.strip())
            if not actual or actual[1] != self.version:
                raise RuntimeError("Downloaded engine reports an unexpected version; existing binary preserved.")
            self.ssh(f"mv -f {stage} {binary}")
        finally:
            # Delete only our uniquely named staged executable, never projects.
            try:
                self.ssh(f"rm -f {stage}", capture=True, check=False)
            except (OSError, subprocess.SubprocessError):
                pass

    def run(self):
        # Never launch or replace an engine behind an existing live API.
        if port_open(self.vm.API_PORT):
            progress("A local service already uses 127.0.0.1:8787. Keep its Termux session open and use your saved token, or return to the original server terminal and press Ctrl+C before retrying.")
            return 20
        self.boot()
        if self.guest_occupied():
            progress("A service is already running inside the guest. Return to its original Termux session and stop it with Ctrl+C before retrying; it has not been changed.")
            return 20
        self.provision()
        self.engine()
        if port_open(self.vm.API_PORT):
            progress("Another local service started during setup. No competing agent will be started.")
            return 20
        return 0

def main():
    os.umask(0o077)
    generation, root, version = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
    lock = os.open(root/"setup.lock", os.O_CREAT | os.O_RDWR | os.O_NOFOLLOW, 0o600)
    try:
        metadata=os.fstat(lock)
        if not stat.S_ISREG(metadata.st_mode) or metadata.st_nlink != 1:
            raise RuntimeError("Unsafe setup lock.")
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise RuntimeError("Another setup is running. Return to its Termux session.")
        vm=load_runtime(generation)
        return Setup(vm, vm.DEFAULT_STATE, generation, version).run()
    finally:
        os.close(lock)

if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        print("Setup interrupted. Existing VM/project data preserved.", file=sys.stderr)
        sys.exit(130)
    except (RuntimeError, OSError, subprocess.SubprocessError) as error:
        print(f"Setup failed: {error}\nRetry the same setup command. Do not delete your VM.", file=sys.stderr)
        sys.exit(1)
PYAUTO
  # Isolated mode also avoids imports from the user's current folder.
  result=0
  python3 -I "$stage/automatic_setup.py" "$generation" "$root" "$expected" || result=$?
  if [[ "$result" == 20 ]]; then exit 0; fi
  [[ "$result" == 0 ]] || exit "$result"
  rm -rf -- "$stage"
  trap - EXIT
  echo
  echo "Setup complete. Enter your existing guest keyring passphrase (or choose one on first use)."
  echo "Copy the local token shown after startup into AccordCode. Keep this Termux session open."
  # The bootstrap was piped from curl; only the terminal is allowed to supply
  # the keyring prompt. No token is captured, stored or passed via arguments.
  exec python3 -I "$generation/vm.py" serve --project default </dev/tty
fi
if [[ ! -e "$HOME/.local/share/accordcode-vm" ]]; then
  python3 vm.py init
else
  echo "Existing VM and project disk preserved."
fi
echo
echo "Runtime downloaded. Start or resume your VM:"
echo "  cd \"$root/current\" && python3 vm.py start"
echo "After the guest packages are ready (vm.py status):"
echo "  python3 vm.py install-engine ./accordcode-linux-aarch64"
echo "  python3 vm.py serve --project default"
