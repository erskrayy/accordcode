#!/bin/bash
# Run only as cloud-init root with a verified, read-only app-private CIDATA image.
set -euo pipefail
umask 077
cd /run/accord-seed
mountpoint -q .
findmnt -no OPTIONS . | grep -qE '(^|,)ro(,|$)'
test "$(uname -m)" = aarch64
test "$(id -u)" -eq 0
test "$(id -u accord)" -gt 0

# Use the Android system resolver if the native app started its loopback
# relay. The probe is local only and does not resolve a public name.
# A missing relay/backend or older Android retains normal slirp DNS.
configure_android_dns() {
    command -v resolvectl >/dev/null 2>&1 || return 0
    if ! python3 - <<'ACCORD_DNS_PROBE'
import socket
try:
    with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as sock:
        sock.settimeout(1.0)
        sock.sendto(b"ACCORD-DNS-PROBE-v1",("10.0.2.2",15353))
        answer,peer=sock.recvfrom(128)
        if peer!=("10.0.2.2",15353) or answer!=b"ACCORD-DNS-READY-v1":
            raise ValueError("unexpected relay")
except (OSError,ValueError):
    raise SystemExit(1)
ACCORD_DNS_PROBE
    then return 0; fi
    # Apply only in memory to the default private NAT interface. Its persistent
    # network configuration is preserved, and restart restores ordinary DNS.
    local iface
    for _ in {1..8}; do
        iface="$(ip -o -4 addr show 2>/dev/null | awk '$4 ~ /^10\.0\.2\.15\// {print $2; exit}')"
        if [[ -n "$iface" ]] && resolvectl dns "$iface" "10.0.2.2:15353" >/dev/null 2>&1; then
            resolvectl domain "$iface" '~.' >/dev/null 2>&1 || true
            resolvectl default-route "$iface" yes >/dev/null 2>&1 || true
            resolvectl flush-caches >/dev/null 2>&1 || true
            return 0
        fi
        sleep 0.5
    done
    return 0
}
configure_android_dns || true

# Once initial setup is durable, use a local boot unit instead of waiting for
# cloud-init on each subsequent launch. Keep cloud-init enabled unless the
# launcher and its enablement have both succeeded. Never change the disk's
# identity, installed projects, keyring or the signed seed repair flow.
install_fast_boot() {
    local marker=/var/lib/accordcode-embedded/provisioned-v1
    [[ -f "$marker" && -x /usr/local/bin/accordcode ]] || return 0
    local lib=/usr/local/lib/accordcode-embedded
    local flag=/var/lib/accordcode-embedded/fast-boot-v1
    if [[ -f "$flag" && -x "$lib/fast-boot.sh" && -f /etc/systemd/system/accordcode-provision.service &&
          -f /etc/cloud/cloud-init.disabled ]] && systemctl is-enabled --quiet accordcode-provision.service; then
        return 0
    fi
    # cloud-init must have left a persistent network configuration. A boot
    # using only /run network configuration still needs cloud-init.
    local path network=""
    for path in /etc/systemd/network /etc/netplan /etc/network/interfaces.d; do
        [[ -d "$path" ]] || continue
        network="$(find "$path" -maxdepth 1 -type f \( -name '*.network' -o -name '*.yaml' -o -name '*cloud-init*' \) -print -quit 2>/dev/null || true)"
        [[ -z "$network" ]] || break
    done
    [[ -n "$network" ]] || return 0
    install -d -o root -g root -m 0755 "$lib" || return 1
    local launcher unit
    launcher="$(mktemp "$lib/.fast-boot.XXXXXX")" || return 1
    unit="$(mktemp /etc/systemd/system/.accordcode-provision.XXXXXX)" || { rm -f "$launcher"; return 1; }
    cat > "$launcher" <<'ACCORD_FAST_BOOT' || { rm -f "$launcher" "$unit"; return 1; }
#!/bin/bash
set -euo pipefail
umask 077
emit() {
    timeout 2 sh -c '[ -c /dev/virtio-ports/accordcode.bootstrap ] && printf "%s\n" "$1" > /dev/virtio-ports/accordcode.bootstrap' _ "$1" || true
}
cleanup() {
    rc=$?
    if (( rc != 0 )); then
        emit '{"version":1,"status":"failed","phase":"mount-seed","code":"seed"}'
    fi
    umount /run/accord-seed 2>/dev/null || true
}
trap cleanup EXIT
for i in $(seq 1 60); do
    [[ ! -c /dev/virtio-ports/accordcode.bootstrap ]] || break
    sleep 1
done
test -c /dev/virtio-ports/accordcode.bootstrap
timeout 2 sh -c '[ -c /dev/ttyAMA0 ] && printf "%s\n" "ACCORD_BOOT: fast-launcher" > /dev/ttyAMA0' 2>/dev/null || true
emit '{"version":1,"status":"progress","phase":"boot"}'
mkdir -p /run/accord-seed
for i in $(seq 1 60); do
    [[ ! -b /dev/disk/by-label/CIDATA ]] || break
    sleep 1
done
mount -o ro,nodev,nosuid,noexec -L CIDATA /run/accord-seed
emit '{"version":1,"status":"progress","phase":"mount-seed"}'
/bin/bash /run/accord-seed/provision.sh
ACCORD_FAST_BOOT
    cat > "$unit" <<'ACCORD_FAST_UNIT' || { rm -f "$launcher" "$unit"; return 1; }
[Unit]
Description=AccordCode local Debian boot
After=local-fs.target systemd-udevd.service
ConditionPathExists=/var/lib/accordcode-embedded/provisioned-v1

[Service]
Type=oneshot
ExecStart=/bin/bash /usr/local/lib/accordcode-embedded/fast-boot.sh
TimeoutStartSec=15min
TimeoutStopSec=20s
KillMode=control-group

[Install]
WantedBy=multi-user.target
ACCORD_FAST_UNIT
    chmod 0700 "$launcher" && chmod 0644 "$unit" &&
        mv -f "$launcher" "$lib/fast-boot.sh" &&
        mv -f "$unit" /etc/systemd/system/accordcode-provision.service ||
        { rm -f "$launcher" "$unit"; return 1; }
    if systemctl daemon-reload && systemctl enable accordcode-provision.service &&
       systemctl is-enabled --quiet accordcode-provision.service &&
       sync "$lib/fast-boot.sh" /etc/systemd/system/accordcode-provision.service /etc/systemd/system/multi-user.target.wants; then
        # Disable only auto-start. This boot and the local launcher still
        # explicitly start the engine; repair runs before that startup.
        systemctl disable accordcode-embedded.service || return 0
        touch /etc/cloud/cloud-init.disabled || return 1
        sync /etc/cloud/cloud-init.disabled /etc/cloud || return 1
        printf '1\n' > "$flag" || return 1
        sync "$flag" || return 1
    fi
    return 0
}

# The harness payload is also part of a support repair. Reading the
# unchanged signed seed is cheap; don't treat an older/missing harness as
# current merely because engine, bootstrap and service hashes still match.
harness_files_match() {
    local installed=/usr/local/lib/accordcode name
    [[ -d "$installed" && ! -L "$installed" ]] || return 1
    for name in harness.py harness_pty.py; do
        [[ -f "$installed/$name" && ! -L "$installed/$name" ]] || return 1
        cmp -s "$name" "$installed/$name" || return 1
    done
}

# Existing 1.0.2 cloud-init caches the old 15-minute launcher unit. Hand off
# to a separate, bounded worker after that launcher has exited/unmounted the
# seed. This keeps the same instance-id/disk and works even with cached
# cloud-init data. Never restart a previously provisioned guest.
if [[ "${1:-}" != --worker ]]; then
    marker=/var/lib/accordcode-embedded/provisioned-v1
    if [[ -f "$marker" && -x /usr/local/bin/accordcode && -f /etc/systemd/system/accordcode-embedded.service \
            && ! -e /var/lib/accordcode-embedded/engine-upgrade-pending \
            && ! -e /usr/local/lib/accordcode-embedded/.upgrade-pending ]]; then
        grep -Eq '^[0-9a-f]{64}  accordcode-linux-aarch64$' engine.sha256
        test "$(wc -l < engine.sha256)" -eq 1
        if [[ "$(cat "$marker")" == "$(cut -d ' ' -f 1 engine.sha256)" ]] &&
           cmp -s bootstrap.py /usr/local/lib/accordcode-embedded/bootstrap.py &&
           cmp -s accordcode-embedded.service /etc/systemd/system/accordcode-embedded.service &&
           harness_files_match; then
            install_fast_boot || true
            systemctl start --no-block accordcode-embedded.service
            exit 0
        fi
    fi
    cat > /run/accordcode-provision-worker-launcher <<'ACCORD_WORKER'
#!/bin/bash
set -euo pipefail
umask 077
emit() {
    timeout 2 sh -c '[ -c /dev/virtio-ports/accordcode.bootstrap ] && printf "%s\n" "$1" > /dev/virtio-ports/accordcode.bootstrap' _ "$1" || true
}
mounted=0
cleanup() {
    rc=$?
    if (( rc != 0 )); then
        if (( mounted == 0 )); then
            emit '{"version":1,"status":"failed","phase":"mount-seed","code":"seed"}'
        else
            # Fallback if the worker exits before installing its own detailed
            # error trap. The host acts on the first failed message.
            emit '{"version":1,"status":"failed","phase":"configuring-engine","code":"configure"}'
        fi
    fi
    umount /run/accord-seed 2>/dev/null || true
}
trap cleanup EXIT
emit '{"version":1,"status":"progress","phase":"mount-seed"}'
mkdir -p /run/accord-seed
mount -o ro,nodev,nosuid,noexec -L CIDATA /run/accord-seed
test -f /run/accord-seed/provision.sh
mounted=1
/bin/bash /run/accord-seed/provision.sh --worker
ACCORD_WORKER
    chmod 0700 /run/accordcode-provision-worker-launcher
    # Type=oneshot and After=original launcher guarantees its EXIT unmount
    # has completed before the worker mounts the same read-only volume.
    systemd-run --no-block --unit=accordcode-provision-worker.service \
        --property=Type=oneshot --property=After=accordcode-provision.service \
        --property=TimeoutStartSec=55min --property=TimeoutStopSec=30s \
        --property=KillMode=control-group /bin/bash /run/accordcode-provision-worker-launcher
    exit 0
fi


# Existing successful installs never reinstall Linux packages just to update
# the AccordCode runtime. A pending root transaction is recovered first,
# including power loss between atomic file replacements and marker commit.
if [[ -f /var/lib/accordcode-embedded/provisioned-v1 || -e /var/lib/accordcode-embedded/engine-upgrade-pending ]]; then
    /usr/bin/python3 - /run/accord-seed <<'ACCORD_ENGINE_UPGRADE_PY'
import hashlib
import json
import os
from pathlib import Path
import pwd
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time

STATE = Path("/var/lib/accordcode-embedded")
MARKER = STATE / "provisioned-v1"
PENDING = STATE / "engine-upgrade-pending"
ROLLBACK = STATE / "engine-upgrade-rollback-v1"
FLAG = Path("/usr/local/lib/accordcode-embedded/.upgrade-pending")
DROPIN = Path("/run/systemd/system/accordcode-embedded.service.d/95-engine-upgrade.conf")
RUN = Path("/run/accordcode-embedded")
RECEIPT = RUN / "upgrade-ready"
ACK = RUN / "upgrade-committed"
FILES = {"engine": Path("/usr/local/bin/accordcode"),
         "bootstrap": Path("/usr/local/lib/accordcode-embedded/bootstrap.py"),
         "service": Path("/etc/systemd/system/accordcode-embedded.service")}
SEED_FILES = {"engine": "accordcode-linux-aarch64", "bootstrap": "bootstrap.py",
              "service": "accordcode-embedded.service"}
MODES = {"engine": 0o755, "bootstrap": 0o755, "service": 0o644}
SERVICE = "accordcode-embedded.service"
HEX = re.compile(r"[0-9a-f]{64}")

# Verified, signed-APK harness manager payload, never run as root.
HARNESS_DIR = Path("/usr/local/lib/accordcode")
HARNESS_NAMES = ("harness.py", "harness_pty.py")
HARNESS_OWNER = 0
HARNESS_GROUP = 0

def harness_payload(seed):
    path = seed / "harness.sha256"
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 4096:
        raise ValueError("invalid harness manifest")
    text = path.read_bytes().decode("ascii")
    expected = r"([0-9a-f]{64})  harness\.py\n([0-9a-f]{64})  harness_pty\.py\n"
    match = re.fullmatch(expected, text)
    if match is None:
        raise ValueError("invalid harness manifest")
    payload = {}
    for name, pin in zip(HARNESS_NAMES, match.groups()):
        source = seed / name
        if source.is_symlink() or not source.is_file() or not 0 < source.stat().st_size <= 65536:
            raise ValueError("invalid harness file")
        data = source.read_bytes()
        if hashlib.sha256(data).hexdigest() != pin:
            raise ValueError("harness checksum mismatch")
        payload[name] = data
    return payload

def deploy_harness(payload):
    # All payload has already been verified. Service is stopped, or this is
    # the original fresh provisioning before the service has ever been enabled.
    # Each replacement is durable and atomic; a crash leaves scripts inert
    # until next boot retries the same verified seed transaction.
    try:
        HARNESS_DIR.mkdir(mode=0o755)
        fd = os.open(HARNESS_DIR.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    except FileExistsError:
        pass
    info = HARNESS_DIR.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != HARNESS_OWNER or info.st_gid != HARNESS_GROUP or info.st_mode & 0o022:
        raise ValueError("unsafe harness installation directory")
    # Root cloud-init uses umask 077. Directory and scripts must be readable
    # by the unprivileged accord service, never writable by that account.
    os.chmod(HARNESS_DIR, 0o755)
    for name in HARNESS_NAMES:
        fd, temp = tempfile.mkstemp(prefix=".accord-harness-", dir=HARNESS_DIR)
        try:
            with os.fdopen(fd, "wb") as f:
                os.fchmod(f.fileno(), 0o644)
                f.write(payload[name])
                f.flush()
                os.fsync(f.fileno())
            os.replace(temp, HARNESS_DIR / name)
            fd = os.open(HARNESS_DIR, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        finally:
            Path(temp).unlink(missing_ok=True)

def harness_matches(payload):
    try:
        info = HARNESS_DIR.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != HARNESS_OWNER or info.st_gid != HARNESS_GROUP or info.st_mode & 0o022:
            return False
        for name, data in payload.items():
            f = HARNESS_DIR / name
            info = f.lstat()
            if (not stat.S_ISREG(info.st_mode) or info.st_uid != HARNESS_OWNER or
                    info.st_gid != HARNESS_GROUP or info.st_mode & 0o022 or
                    info.st_size != len(data) or f.read_bytes() != data):
                return False
        return True
    except OSError:
        return False

def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()

def fsync_dir(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)

def atomic_write(path, data, mode):
    fd, temp = tempfile.mkstemp(prefix=".accord-upgrade-", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as f:
            os.fchmod(f.fileno(), mode)
            f.write(data)
            f.flush()
            os.fsync(f.fileno())
        os.replace(temp, path)
        fsync_dir(path.parent)
    finally:
        Path(temp).unlink(missing_ok=True)

def atomic_copy(source, dest, mode):
    fd, temp = tempfile.mkstemp(prefix=".accord-upgrade-", dir=dest.parent)
    try:
        with os.fdopen(fd, "wb") as f, source.open("rb") as src:
            os.fchmod(f.fileno(), mode)
            shutil.copyfileobj(src, f, 1024 * 1024)
            f.flush()
            os.fsync(f.fileno())
        os.replace(temp, dest)
        fsync_dir(dest.parent)
    finally:
        Path(temp).unlink(missing_ok=True)

def unlink_synced(path):
    if path.exists() or path.is_symlink():
        path.unlink()
        fsync_dir(path.parent)

def marker_value():
    value = MARKER.read_text("ascii").strip()
    if not HEX.fullmatch(value):
        raise ValueError("invalid installed marker")
    return value

def write_marker(value):
    if not HEX.fullmatch(value):
        raise ValueError("invalid installed target")
    atomic_write(MARKER, (value + "\n").encode("ascii"), 0o600)

def seed_target(seed):
    text = (seed / "engine.sha256").read_text("ascii")
    if not re.fullmatch(r"[0-9a-f]{64}  accordcode-linux-aarch64\n?", text):
        raise ValueError("invalid seed target")
    return text[:64]

def ctl(*args):
    subprocess.run(["/usr/bin/systemctl", *args], stdin=subprocess.DEVNULL,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=60, check=True)

def emit(value, phase="upgrading-engine", code=None):
    message = {"version": 1, "status": value, "phase": phase}
    if code is not None:
        message["code"] = code
    line = (json.dumps(message, separators=(",", ":")) + "\n").encode()
    try:
        fd = os.open("/dev/virtio-ports/accordcode.bootstrap", os.O_WRONLY | os.O_NONBLOCK | os.O_CLOEXEC)
        try:
            os.write(fd, line)
        finally:
            os.close(fd)
    except OSError:
        pass

def read_journal():
    path = PENDING / "journal.json"
    if path.stat().st_size > 4096:
        raise ValueError("invalid upgrade journal")
    journal = json.loads(path.read_text("ascii"))
    if (not isinstance(journal, dict) or set(journal) != {"version", "old", "new"}
            or journal["version"] != 1):
        raise ValueError("invalid upgrade journal")
    for side in ("old", "new"):
        pins = journal[side]
        if (not isinstance(pins, dict) or set(pins) != set(FILES)
                or not all(isinstance(v, str) and HEX.fullmatch(v) for v in pins.values())):
            raise ValueError("invalid upgrade pins")
    return journal

def verified_slot(journal, side):
    for name, pin in journal[side].items():
        f = PENDING / (side + "-" + name)
        if not f.is_file() or f.is_symlink() or digest(f) != pin:
            raise ValueError("invalid upgrade rollback slot")

def live_matches(pins):
    return all(f.is_file() and not f.is_symlink() and digest(f) == pins[name] for name, f in FILES.items())

def clear_dropin():
    unlink_synced(DROPIN)
    ctl("daemon-reload")

def retain_rollback():
    # Root-owned dedicated previous runtime slot only; never a project path.
    if ROLLBACK.exists():
        shutil.rmtree(ROLLBACK)
    os.rename(PENDING, ROLLBACK)
    fsync_dir(STATE)

def prepare(seed, old_hash, target):
    if digest(FILES["engine"]) != old_hash:
        raise ValueError("installed engine does not match marker")
    stage = Path(tempfile.mkdtemp(prefix=".upgrade-stage-", dir=STATE))
    try:
        pins = {"version": 1, "old": {}, "new": {}}
        for name, live in FILES.items():
            if not live.is_file() or live.is_symlink():
                raise ValueError("installed runtime file missing")
            old = stage / ("old-" + name)
            new = stage / ("new-" + name)
            atomic_copy(live, old, MODES[name])
            atomic_copy(seed / SEED_FILES[name], new, MODES[name])
            pins["old"][name] = digest(old)
            pins["new"][name] = digest(new)
        if pins["old"]["engine"] != old_hash or pins["new"]["engine"] != target:
            raise ValueError("staged engine hash mismatch")
        # The package is an APK-pinned trusted binary. Refuse one that cannot
        # even execute before touching the existing runtime.
        version = subprocess.run([str(stage / "new-engine"), "--version"], stdin=subprocess.DEVNULL,
                                 stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, timeout=120, check=True).stdout.strip()
        if version != b"accordcode 0.0.1 (contract 1)":
            raise ValueError("unexpected staged engine version")
        atomic_write(stage/"journal.json", (json.dumps(pins, sort_keys=True)+"\n").encode("ascii"), 0o600)
        fsync_dir(stage)
        os.rename(stage, PENDING)
        fsync_dir(STATE)
        return pins
    finally:
        if stage.exists():
            shutil.rmtree(stage)

def restore(journal):
    # Stop either old or new service before touching its executable. Keep the
    # flag and pending journal until all old files/marker are durable again.
    verified_slot(journal, "old")
    ctl("stop", SERVICE)
    for name, dest in FILES.items():
        atomic_copy(PENDING/("old-" + name), dest, MODES[name])
    write_marker(journal["old"]["engine"])
    clear_dropin()
    unlink_synced(FLAG)
    shutil.rmtree(PENDING)
    fsync_dir(STATE)

def same_engine_commit(journal):
    # An engine hash alone does not distinguish pre- and post-health state when
    # only bootstrap/service changed. A root-owned durable proof binds the
    # complete verified transaction journal before we retire its rollback slot.
    if journal["old"]["engine"] != journal["new"]["engine"]:
        return True
    path = PENDING / "health-commit.sha256"
    return path.is_file() and not path.is_symlink() and path.stat().st_size == 65 and path.read_text("ascii") == digest(PENDING / "journal.json") + "\n"

def recover():
    if not PENDING.exists():
        return
    journal = read_journal()
    # Crash after actual health-verified marker commit, before journal/ACK
    # housekeeping: the new live files and committed marker are authoritative.
    if marker_value() == journal["new"]["engine"] and live_matches(journal["new"]) and same_engine_commit(journal):
        verified_slot(journal, "old")
        clear_dropin()
        unlink_synced(FLAG)
        retain_rollback()
    else:
        restore(journal)

def wait_receipt(target):
    uid = pwd.getpwnam("accord").pw_uid
    deadline = time.monotonic() + 600
    started = time.monotonic()
    while time.monotonic() < deadline:
        try:
            fd = os.open(RECEIPT, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
        except FileNotFoundError:
            fd = None
        if fd is not None:
            try:
                info = os.fstat(fd)
                if not stat.S_ISREG(info.st_mode) or info.st_uid != uid or info.st_size != 65:
                    raise ValueError("invalid runtime readiness receipt")
                if os.read(fd, 66) != (target+"\n").encode("ascii"):
                    raise ValueError("wrong runtime readiness receipt")
                return
            finally:
                os.close(fd)
        now = time.monotonic()
        if now - started > 5:
            active = subprocess.run(["/usr/bin/systemctl", "is-active", "--quiet", SERVICE],
                                    timeout=15, check=False)
            if active.returncode != 0:
                raise RuntimeError("new runtime stopped")
        # No root writer while the bootstrap owns the private virtio port.
        # Its own phases drive the host watchdog; this deadline is < host idle.
        time.sleep(.5)
    raise RuntimeError("runtime readiness deadline")

def upgrade(seed):
    target = seed_target(seed)
    recover()
    harness = harness_payload(seed)
    old = marker_value()
    if old == target:
        if digest(FILES["engine"]) != target:
            raise ValueError("installed engine marker mismatch")
        support_matches = all(FILES[name].is_file() and not FILES[name].is_symlink()
                              and digest(FILES[name]) == digest(seed / SEED_FILES[name])
                              for name in ("bootstrap", "service"))
        if support_matches and harness_matches(harness):
            unlink_synced(FLAG)
            if DROPIN.exists():
                clear_dropin()
            ctl("start", "--no-block", SERVICE)
            return
    committed = False
    try:
        journal = prepare(seed, old, target)
        # Durable flag is readable by the unprivileged runtime. It gates any
        # accidental early boot of a partially swapped runtime after power loss.
        atomic_write(FLAG, (target+"\n").encode("ascii"), 0o644)
        ctl("stop", SERVICE)
        emit("progress")
        verified_slot(journal, "new")
        deploy_harness(harness)
        for name, dest in FILES.items():
            atomic_copy(PENDING/("new-" + name), dest, MODES[name])
        DROPIN.parent.mkdir(parents=True, exist_ok=True)
        atomic_write(DROPIN, ("[Service]\nEnvironment=ACCORDCODE_UPGRADE_HASH="+target+"\n").encode("ascii"), 0o644)
        # RuntimeDirectory is normally removed by systemd on stop. Unlink any
        # old receipts explicitly before starting the newly verified runtime.
        RECEIPT.unlink(missing_ok=True)
        ACK.unlink(missing_ok=True)
        ctl("daemon-reload")
        ctl("start", "--no-block", SERVICE)
        wait_receipt(target)
        if not live_matches(journal["new"]):
            raise ValueError("new runtime changed")
        write_marker(target)
        if old == target:
            atomic_write(PENDING / "health-commit.sha256", (digest(PENDING / "journal.json") + "\n").encode("ascii"), 0o600)
        committed = True
        # Bootstrap cannot report running until this root-owned public-digest
        # acknowledgment exists, so host success implies the durable commit.
        atomic_write(ACK, (target+"\n").encode("ascii"), 0o644)
        clear_dropin()
        unlink_synced(FLAG)
        retain_rollback()
    except BaseException:
        if not committed and PENDING.exists():
            restore(read_journal())
        raise

if __name__ == "__main__":
    try:
        upgrade(Path(sys.argv[1]))
    except BaseException:
        # Never disclose raw exception text or credentials on the wire.
        emit("failed", code="upgrade")
        sys.exit(1)
ACCORD_ENGINE_UPGRADE_PY
    install_fast_boot || true
    exit 0
fi

phase=mount-seed
failure_code=seed
cache=""
# Only allow explicit phase/code enums and numeric progress; never pass
# package names, command output, paths, credentials or exception text.
emit() {
    timeout 2 sh -c '[ -c /dev/virtio-ports/accordcode.bootstrap ] && printf "%s\n" "$1" > /dev/virtio-ports/accordcode.bootstrap' _ "$1" || true
}
progress() {
    phase="$1"
    emit "{\"version\":1,\"status\":\"progress\",\"phase\":\"$phase\"}"
}
cleanup() {
    rc=$?
    trap - EXIT
    if [[ -n "$cache" ]]; then rm -rf -- "$cache"; fi
    if (( rc != 0 )); then
        emit "{\"version\":1,\"status\":\"failed\",\"phase\":\"$phase\",\"code\":\"$failure_code\"}"
    fi
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 124' TERM INT
# Legacy launcher may have emitted its initial status before udev produced the
# named link. The worker waits briefly and reports the failure to the PL011
# console even if the private channel is absent. No unrelated device is opened.
for i in $(seq 1 60); do
    [[ ! -c /dev/virtio-ports/accordcode.bootstrap ]] || break
    sleep 1
done
if [[ ! -c /dev/virtio-ports/accordcode.bootstrap ]]; then
    timeout 2 sh -c '[ -c /dev/ttyAMA0 ] && printf "%s\n" "ACCORD_BOOT: port-missing" > /dev/ttyAMA0' 2>/dev/null || true
    failure_code=port
    exit 1
fi
progress mount-seed
# Accept only one well-formed checksum record for the exact expected binary.
grep -Eq '^[0-9a-f]{64}  accordcode-linux-aarch64$' engine.sha256
test "$(wc -l < engine.sha256)" -eq 1
sha256sum --strict --check engine.sha256
failure_code=configure
# Only the guest's own Debian OS is provisioned. Do not erase user projects,
# configuration, or keyrings, even after an interrupted install.
tools=(/usr/bin/bwrap /usr/bin/gnome-keyring-daemon /usr/bin/secret-tool /usr/bin/dbus-run-session /usr/bin/python3 /usr/bin/git /usr/bin/curl)
export DEBIAN_FRONTEND=noninteractive APT_LISTCHANGES_FRONTEND=none
audit="$(dpkg --audit)"
repair=0
if [[ -n "$audit" ]]; then
    progress installing-packages
    failure_code=packages
    # A previous interrupted install may need to complete package configuration.
    if ! timeout --kill-after=20s 300s /usr/bin/unshare --net -- /usr/bin/dpkg --configure -a; then repair=1; fi
fi
missing=0
for tool in "${tools[@]}"; do
    if [[ ! -x "$tool" ]]; then missing=1; fi
done
if [[ ! -s /etc/ssl/certs/ca-certificates.crt ]]; then missing=1; fi
if (( missing || repair )); then
    # All components were downloaded and SHA256-verified by Android against its
    # bundled Debian pin manifest. Re-verify inside the guest before dpkg sees
    # anything, with an exact member allowlist (no path traversal, symlinks,
    # hardlinks, devices, duplicate or extra members).
    cache=/var/cache/accordcode-embedded/offline-debs
    install -d -o root -g root -m 0700 /var/cache/accordcode-embedded
    rm -rf -- "$cache"
    mkdir -m 0700 "$cache"
    progress verifying-packages
    failure_code=bundle
    /usr/bin/python3 - /run/accord-seed/debian-packages.json /run/accord-seed/debian-packages.tar "$cache" <<'ACCORD_OFFLINE_PY'
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tarfile
import time
from urllib.parse import urlsplit

manifest, archive, destination = map(Path, sys.argv[1:])
if not manifest.is_file() or manifest.stat().st_size > 512 * 1024:
    raise ValueError("invalid offline manifest")

def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate manifest field")
        result[key] = value
    return result

spec = json.loads(manifest.read_text(), object_pairs_hook=unique_object)
if (not isinstance(spec, dict) or type(spec.get("version")) is not int or spec["version"] != 1
        or spec.get("architecture") != "arm64"):
    raise ValueError("invalid offline manifest version")
packages = spec.get("packages")
if not isinstance(packages, list) or not 1 <= len(packages) <= 512:
    raise ValueError("invalid offline package count")
def emit_verified(done, total):
    line = (json.dumps({"version": 1, "status": "progress", "phase": "verifying-packages",
                        "done": done, "total": total}, separators=(",", ":")) + "\n").encode()
    try:
        fd = os.open("/dev/virtio-ports/accordcode.bootstrap", os.O_WRONLY | os.O_NONBLOCK | os.O_CLOEXEC)
        try:
            os.write(fd, line)
        finally:
            os.close(fd)
    except OSError:
        pass

expected = {}
total = 0
for p in packages:
    if not isinstance(p, dict) or not set(p).issuperset({"filename", "size", "sha256", "url"}):
        raise ValueError("invalid package pin")
    name, size, digest = p["filename"], p["size"], p["sha256"]
    if (not isinstance(name, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.+_~-]{0,180}\.deb", name)
            or name in expected or type(size) is not int or not 1 <= size <= 128 * 1024 * 1024
            or not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest)):
        raise ValueError("invalid or repeated package pin")
    url = urlsplit(p["url"])
    if (url.scheme != "https" or url.netloc != "deb.debian.org" or url.query or url.fragment
            or not url.path.startswith(("/debian/pool/", "/debian-security/pool/"))
            or url.path.rsplit("/", 1)[-1] != name):
        raise ValueError("invalid Debian package source")
    if "fallback_url" in p and (not isinstance(p["fallback_url"], str) or not re.fullmatch(
            r"https://snapshot\.debian\.org/file/[0-9a-f]{40}", p["fallback_url"])):
        raise ValueError("invalid Debian snapshot source")
    expected[name] = (size, digest)
    total += size
if total > 256 * 1024 * 1024:
    raise ValueError("offline bundle too large")
# USTAR headers and 512-byte data padding, plus at most one 10 KiB tar record.
maximum_tar = total + len(expected) * 1024 + 10240
if not archive.is_file() or not total <= archive.stat().st_size <= maximum_tar:
    raise ValueError("invalid offline archive size")
seen = set()
last_sent = 0.0
emit_verified(0, len(expected))
with tarfile.open(archive, "r|") as tf:
    for member in tf:
        name = member.name
        if (member.type not in (tarfile.REGTYPE, tarfile.AREGTYPE) or name not in expected or name in seen
                or member.size != expected[name][0]):
            raise ValueError("unexpected offline archive member")
        fd = os.open(destination / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600)
        digest = hashlib.sha256()
        count = 0
        with os.fdopen(fd, "wb") as f, tf.extractfile(member) as src:
            while chunk := src.read(1024 * 1024):
                count += len(chunk)
                digest.update(chunk)
                f.write(chunk)
        if count != member.size or digest.hexdigest() != expected[name][1]:
            raise ValueError("offline package checksum mismatch")
        seen.add(name)
        now = time.monotonic()
        if len(seen) == len(expected) or now - last_sent >= 1.0:
            emit_verified(len(seen), len(expected))
            last_sent = now
if seen != set(expected):
    raise ValueError("offline archive is missing packages")
ACCORD_OFFLINE_PY
    debs=("$cache"/*.deb)
    # The signed pins already fix each canonical ARM64/all filename and SHA256.
    # APT/dpkg also validate actual architecture. Avoid 106 extra dpkg-deb
    # process launches under phone TCG; reject a foreign-architecture guest.
    [[ "$(dpkg --print-architecture)" == arm64 && -z "$(dpkg --print-foreign-architectures)" ]]
    for deb in "${debs[@]}"; do
        [[ "$deb" == *_arm64.deb || "$deb" == *_all.deb ]]
    done
    # No online fallback or remote package indexes: if a dependency is missing,
    # fail and retry from the same verified local seed on a later boot.
    mkdir -m 0700 "$cache/apt-lists" "$cache/apt-sourceparts"
    : > "$cache/apt-sources.list"
    # Debian APT 3 cannot use --no-download with explicit local .deb paths
    # (it loses the absolute pathname). Permit local file acquisition only:
    # the solver has no remote indexes/sources and its entire process tree,
    # including package maintainer scripts, runs without network interfaces.
    apt_opts=(--no-install-recommends -o Acquire::Retries=0
              -o DPkg::Lock::Timeout=60 -o Dir::Etc::sourcelist="$cache/apt-sources.list"
              -o Dir::Etc::sourceparts="$cache/apt-sourceparts" -o Dir::State::lists="$cache/apt-lists")
    if (( repair )); then apt_opts+=(--fix-broken); fi
    progress installing-packages
    failure_code=packages
    /usr/bin/python3 - "${apt_opts[@]}" -- "${debs[@]}" <<'ACCORD_APT_PROGRESS_PY'
import json
import os
import re
import select
import subprocess
import sys
import time

# Never forward status-fd text. Only accept APT's pmstatus numeric percentage;
# dlstatus covers local archive reads and can reset before dpkg starts.
def emit(percent=None):
    message = {"version": 1, "status": "progress", "phase": "installing-packages"}
    if percent is not None:
        message.update(done=percent, total=100)
    data = (json.dumps(message, separators=(",", ":")) + "\n").encode()
    try:
        fd = os.open("/dev/virtio-ports/accordcode.bootstrap", os.O_WRONLY | os.O_NONBLOCK | os.O_CLOEXEC)
        try:
            os.write(fd, data)
        finally:
            os.close(fd)
    except OSError:
        pass

def parse_apt_percent(line):
    match = re.match(rb"^pmstatus:[^:\r\n]+(?::(?:arm64|all))?:([0-9]{1,3}(?:\.[0-9]+)?):", line)
    if not match:
        return None
    value = float(match[1])
    return int(value) if 0 <= value <= 100 else None

separator = sys.argv.index("--")
options, debs = sys.argv[1:separator], sys.argv[separator+1:]
read_fd, write_fd = os.pipe()
os.set_blocking(read_fd, False)
command = ["/usr/bin/timeout", "--kill-after=30s", "2700s", "/usr/bin/unshare", "--net", "--",
           "/usr/bin/apt-get", *options, "-o", f"APT::Status-Fd={write_fd}",
           "-o", "Dpkg::Use-Pty=0", "-y", "install", *debs]
env = dict(os.environ, LC_ALL="C")
proc = subprocess.Popen(command, pass_fds=(write_fd,), stdin=subprocess.DEVNULL, env=env)
os.close(write_fd)
buffer = bytearray()
last_percent = None
last_sent = 0.0
last_observed = None
eof = False
try:
    while True:
        if eof:
            time.sleep(1)
            readable = []
        else:
            readable, _, _ = select.select([read_fd], [], [], 1)
        if readable:
            try:
                data = os.read(read_fd, 4096)
            except BlockingIOError:
                continue
            if not data:
                eof = True
            buffer.extend(data)
            while b"\n" in buffer:
                line, _, rest = buffer.partition(b"\n")
                buffer = bytearray(rest)
                value = parse_apt_percent(line)
                if value is not None:
                    last_observed = max(value, last_observed or 0)
            if len(buffer) > 8192:
                buffer.clear()
        now = time.monotonic()
        if ((last_observed != last_percent and now - last_sent >= 1)
                or now - last_sent >= 20):
            emit(last_observed)
            last_sent = now
            last_percent = last_observed
        if proc.poll() is not None and (eof or not readable):
            break
    code = proc.wait()
finally:
    os.close(read_fd)
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=30)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
if code == 0:
    emit(100)
sys.exit(code)
ACCORD_APT_PROGRESS_PY
    rm -rf -- "$cache"
    cache=""
fi
progress configuring-engine
failure_code=configure
audit="$(dpkg --audit)"
test -z "$audit"
test -s /etc/ssl/certs/ca-certificates.crt
for tool in "${tools[@]}"; do
    test -x "$tool"
done
/usr/bin/python3 - /run/accord-seed <<'ACCORD_HARNESS_INSTALL_PY'
import hashlib
import os
from pathlib import Path
import re
import stat
import sys
import tempfile

# Verified, signed-APK harness manager payload, never run as root.
HARNESS_DIR = Path("/usr/local/lib/accordcode")
HARNESS_NAMES = ("harness.py", "harness_pty.py")
HARNESS_OWNER = 0
HARNESS_GROUP = 0

def harness_payload(seed):
    path = seed / "harness.sha256"
    if path.is_symlink() or not path.is_file() or path.stat().st_size > 4096:
        raise ValueError("invalid harness manifest")
    text = path.read_bytes().decode("ascii")
    expected = r"([0-9a-f]{64})  harness\.py\n([0-9a-f]{64})  harness_pty\.py\n"
    match = re.fullmatch(expected, text)
    if match is None:
        raise ValueError("invalid harness manifest")
    payload = {}
    for name, pin in zip(HARNESS_NAMES, match.groups()):
        source = seed / name
        if source.is_symlink() or not source.is_file() or not 0 < source.stat().st_size <= 65536:
            raise ValueError("invalid harness file")
        data = source.read_bytes()
        if hashlib.sha256(data).hexdigest() != pin:
            raise ValueError("harness checksum mismatch")
        payload[name] = data
    return payload

def deploy_harness(payload):
    # All payload has already been verified. Service is stopped, or this is
    # the original fresh provisioning before the service has ever been enabled.
    # Each replacement is durable and atomic; a crash leaves scripts inert
    # until next boot retries the same verified seed transaction.
    try:
        HARNESS_DIR.mkdir(mode=0o755)
        fd = os.open(HARNESS_DIR.parent, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    except FileExistsError:
        pass
    info = HARNESS_DIR.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid != HARNESS_OWNER or info.st_gid != HARNESS_GROUP or info.st_mode & 0o022:
        raise ValueError("unsafe harness installation directory")
    # Root cloud-init uses umask 077. Directory and scripts must be readable
    # by the unprivileged accord service, never writable by that account.
    os.chmod(HARNESS_DIR, 0o755)
    for name in HARNESS_NAMES:
        fd, temp = tempfile.mkstemp(prefix=".accord-harness-", dir=HARNESS_DIR)
        try:
            with os.fdopen(fd, "wb") as f:
                os.fchmod(f.fileno(), 0o644)
                f.write(payload[name])
                f.flush()
                os.fsync(f.fileno())
            os.replace(temp, HARNESS_DIR / name)
            fd = os.open(HARNESS_DIR, os.O_RDONLY | os.O_DIRECTORY | os.O_CLOEXEC)
            try:
                os.fsync(fd)
            finally:
                os.close(fd)
        finally:
            Path(temp).unlink(missing_ok=True)

deploy_harness(harness_payload(Path(sys.argv[1])))
ACCORD_HARNESS_INSTALL_PY
install -D -o root -g root -m 0755 accordcode-linux-aarch64 /usr/local/bin/accordcode
/usr/local/bin/accordcode --version >/dev/null
install -D -o root -g root -m 0755 bootstrap.py /usr/local/lib/accordcode-embedded/bootstrap.py
install -D -o root -g root -m 0644 accordcode-embedded.service /etc/systemd/system/accordcode-embedded.service
# Guest has no remotely accessible shell service and no passwordless sudo.
for unit in ssh.service ssh.socket sshd.service; do
    systemctl --no-reload disable --now "$unit" 2>/dev/null || true
    systemctl --no-reload mask "$unit" 2>/dev/null || true
done
if id -nG accord | tr ' ' '\n' | grep -Eq '^(sudo|wheel|adm|disk|root)$'; then
    echo 'Unsafe guest account groups' >&2
    exit 1
fi
# Resolve the virtio device by its exact name, not a variable device number.
printf '%s\n' 'SUBSYSTEM=="virtio-ports", ATTR{name}=="accordcode.bootstrap", OWNER="accord", GROUP="accord", MODE="0600"' >/etc/udev/rules.d/99-accordcode-bootstrap.rules
udevadm control --reload-rules
udevadm trigger --subsystem-match=virtio-ports
udevadm settle --timeout=60
# A service started under accord must be able to open this exact privileged
# link before we durably mark provisioning complete. A missing driver/udev
# rule is retryable and reported instead of silently waiting fifteen minutes.
failure_code=port
for i in $(seq 1 30); do
    if [[ -c /dev/virtio-ports/accordcode.bootstrap ]] &&
       [[ "$(stat -Lc '%u:%g:%a' /dev/virtio-ports/accordcode.bootstrap)" == "$(id -u accord):$(id -g accord):600" ]]; then
        break
    fi
    sleep 1
done
if [[ ! -c /dev/virtio-ports/accordcode.bootstrap ]] ||
   [[ "$(stat -Lc '%u:%g:%a' /dev/virtio-ports/accordcode.bootstrap)" != "$(id -u accord):$(id -g accord):600" ]]; then
    timeout 2 sh -c '[ -c /dev/ttyAMA0 ] && printf "%s\n" "ACCORD_BOOT: port-permission" > /dev/ttyAMA0' 2>/dev/null || true
    exit 1
fi
failure_code=configure
# The marker is created only after every dependency, binary, service and udev
# step succeeded. Until then the same cloud-init instance retries each boot.
systemctl daemon-reload
systemctl enable accordcode-embedded.service
install -d -o root -g root -m 0700 /var/lib/accordcode-embedded
marker="$(mktemp /var/lib/accordcode-embedded/provisioned-v1.XXXXXX)"
printf '%s\n' "$(cut -d ' ' -f 1 engine.sha256)" >"$marker"
mv -f "$marker" /var/lib/accordcode-embedded/provisioned-v1
install_fast_boot || true
systemctl start --no-block accordcode-embedded.service
