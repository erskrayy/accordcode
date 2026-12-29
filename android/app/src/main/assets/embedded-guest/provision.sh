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
tools=(/usr/bin/bwrap /usr/bin/gnome-keyring-daemon /usr/bin/secret-tool /usr/bin/dbus-run-session /usr/bin/python3)
export DEBIAN_FRONTEND=noninteractive APT_LISTCHANGES_FRONTEND=none
audit="$(dpkg --audit)"
repair=0
if [[ -n "$audit" ]]; then
    # A previous interrupted install may need to complete package configuration.
    if ! timeout --kill-after=15s 90s dpkg --configure -a; then repair=1; fi
fi
missing=0
for tool in "${tools[@]}"; do
    if [[ ! -x "$tool" ]]; then missing=1; fi
done
if (( missing || repair )); then
    apt_opts=(-o Acquire::Retries=2 -o Acquire::http::Timeout=20 -o Acquire::https::Timeout=20 -o DPkg::Lock::Timeout=60)
    # Error-Mode=any ensures a stale/missing package index cannot count as success.
    timeout --kill-after=15s 180s apt-get "${apt_opts[@]}" -o APT::Update::Error-Mode=any update
    if (( repair )); then
        timeout --kill-after=15s 150s apt-get "${apt_opts[@]}" -y --fix-broken install
    fi
    timeout --kill-after=15s 240s apt-get "${apt_opts[@]}" -y --no-install-recommends install \
        bubblewrap gnome-keyring libsecret-tools dbus python3
fi
audit="$(dpkg --audit)"
test -z "$audit"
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
