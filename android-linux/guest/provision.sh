#!/bin/bash
# Run only as cloud-init root with a verified, read-only app-private CIDATA image.
set -euo pipefail
umask 077
cd /run/accord-seed
mountpoint -q .
findmnt -no OPTIONS . | grep -qE '(^|,)ro(,|$)'
test "$(uname -m)" = aarch64
test "$(id -u accord)" -gt 0
# Accept only one well-formed checksum record for the exact expected binary.
grep -Eq '^[0-9a-f]{64}  accordcode-linux-aarch64$' engine.sha256
test "$(wc -l < engine.sha256)" -eq 1
sha256sum --strict --check engine.sha256
# Only the guest's own Debian OS is provisioned. Do not erase user projects,
# configuration, or keyrings, even after an interrupted install.
tools=(/usr/bin/bwrap /usr/bin/gnome-keyring-daemon /usr/bin/secret-tool /usr/bin/dbus-run-session /usr/bin/python3 /usr/bin/git /usr/bin/curl)
export DEBIAN_FRONTEND=noninteractive APT_LISTCHANGES_FRONTEND=none
audit="$(dpkg --audit)"
repair=0
if [[ -n "$audit" ]]; then
    # A previous interrupted install may need to complete package configuration.
    if ! timeout --kill-after=15s 90s /usr/bin/unshare --net -- /usr/bin/dpkg --configure -a; then repair=1; fi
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
    cleanup_packages() { rm -rf -- "$cache"; }
    trap cleanup_packages EXIT
    /usr/bin/python3 - /run/accord-seed/debian-packages.json /run/accord-seed/debian-packages.tar "$cache" <<'ACCORD_OFFLINE_PY'
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tarfile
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
if seen != set(expected):
    raise ValueError("offline archive is missing packages")
ACCORD_OFFLINE_PY
    debs=("$cache"/*.deb)
    for deb in "${debs[@]}"; do
        arch="$(dpkg-deb -f "$deb" Architecture)"
        [[ "$arch" == arm64 || "$arch" == all ]]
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
    timeout --kill-after=20s 720s /usr/bin/unshare --net -- /usr/bin/apt-get "${apt_opts[@]}" -y install "${debs[@]}"
    cleanup_packages
    trap - EXIT
fi
audit="$(dpkg --audit)"
test -z "$audit"
test -s /etc/ssl/certs/ca-certificates.crt
for tool in "${tools[@]}"; do
    test -x "$tool"
done
install -D -o root -g root -m 0755 accordcode-linux-aarch64 /usr/local/bin/accordcode
/usr/local/bin/accordcode --version >/dev/null
install -D -o root -g root -m 0755 bootstrap.py /usr/local/lib/accordcode-embedded/bootstrap.py
install -D -o root -g root -m 0644 accordcode-embedded.service /etc/systemd/system/accordcode-embedded.service
# Guest has no remotely accessible shell service and no passwordless sudo.
for unit in ssh.service ssh.socket sshd.service; do
    systemctl disable --now "$unit" 2>/dev/null || true
    systemctl mask "$unit" 2>/dev/null || true
done
if id -nG accord | tr ' ' '\n' | grep -Eq '^(sudo|wheel|adm|disk|root)$'; then
    echo 'Unsafe guest account groups' >&2
    exit 1
fi
# Resolve the virtio device by its exact name, not a variable device number.
printf '%s\n' 'SUBSYSTEM=="virtio-ports", ATTR{name}=="accordcode.bootstrap", OWNER="accord", GROUP="accord", MODE="0600"' >/etc/udev/rules.d/99-accordcode-bootstrap.rules
udevadm control --reload-rules
udevadm trigger --subsystem-match=virtio-ports
udevadm settle
# The marker is created only after every dependency, binary, service and udev
# step succeeded. Until then the same cloud-init instance retries each boot.
systemctl daemon-reload
systemctl enable accordcode-embedded.service
install -d -o root -g root -m 0700 /var/lib/accordcode-embedded
marker="$(mktemp /var/lib/accordcode-embedded/provisioned-v1.XXXXXX)"
printf '%s\n' "$(cut -d ' ' -f 1 engine.sha256)" >"$marker"
mv -f "$marker" /var/lib/accordcode-embedded/provisioned-v1
systemctl start --no-block accordcode-embedded.service
