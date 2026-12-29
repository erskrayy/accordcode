#!/bin/bash
# Run only as cloud-init root with a verified, read-only app-private CIDATA image.
set -euo pipefail
umask 077
cd /run/accord-seed
mountpoint -q .
findmnt -no OPTIONS . | grep -qE '(^|,)ro(,|$)'
test "$(uname -m)" = aarch64
test "$(id -u accord)" -gt 0
for tool in /usr/bin/bwrap /usr/bin/gnome-keyring-daemon /usr/bin/secret-tool /usr/bin/dbus-run-session /usr/bin/python3; do
    test -x "$tool"
done
# Accept only one well-formed checksum record for the exact expected binary.
grep -Eq '^[0-9a-f]{64}  accordcode-linux-aarch64$' engine.sha256
test "$(wc -l < engine.sha256)" -eq 1
sha256sum --strict --check engine.sha256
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
# First start is deliberately queued: cloud-final.service must finish first.
systemctl daemon-reload
systemctl enable accordcode-embedded.service
systemctl start --no-block accordcode-embedded.service
