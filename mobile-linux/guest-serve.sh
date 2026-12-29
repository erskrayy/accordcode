#!/bin/bash
set -euo pipefail
umask 077
project="${1:?project required}"
network="${2:-no}"
[[ "$project" =~ ^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$ ]] || exit 2
[[ "$network" == yes || "$network" == no ]] || exit 2
[[ "$(id -u)" != 0 ]] || { echo "Do not run agent as root" >&2; exit 1; }
root="$HOME/Projects"
mkdir -p "$root/$project"
workspace="$(realpath "$root/$project")"
[[ "$(realpath "$root")" == "$HOME/Projects" && "$workspace" == "$root/$project" ]] || {
  echo "Workspace symlinks are not allowed" >&2; exit 1;
}
command -v "$HOME/.local/bin/accordcode" >/dev/null || { echo "Install the agent first" >&2; exit 1; }
# Real namespaces, not a PRoot imitation. Mirror the backend mount boundary.
if ! /usr/bin/bwrap --ro-bind /usr /usr --ro-bind-try /bin /bin --ro-bind-try /lib /lib \
    --ro-bind-try /lib64 /lib64 --tmpfs /tmp --proc /proc --dev /dev \
    --bind "$workspace" "$workspace" --unshare-all --die-with-parent \
    --chdir "$workspace" -- /bin/bash -c 'test -w . && test ! -e /etc/passwd'; then
  echo "Real Linux namespace sandbox unavailable; refusing to run tools" >&2
  exit 1
fi
if [[ -z "${DBUS_SESSION_BUS_ADDRESS:-}" ]]; then
  exec dbus-run-session -- "$0" "$project" "$network"
fi
read -rsp "Guest keyring passphrase (choose one on first use): " keyring_password
printf '\n'
[[ -n "$keyring_password" ]] || exit 1
printf '%s' "$keyring_password" | gnome-keyring-daemon --unlock --components=secrets >/dev/null
unset keyring_password
# Check actually unlocked secret storage without using any provider credential.
nonce="$(cat /proc/sys/kernel/random/uuid)"
cleanup() { secret-tool clear accordcode_vm_probe "$nonce" >/dev/null 2>&1 || true; }
trap cleanup EXIT
printf '%s' "$nonce" | secret-tool store --label='AccordCode runtime check' accordcode_vm_probe "$nonce"
[[ "$(secret-tool lookup accordcode_vm_probe "$nonce")" == "$nonce" ]] || { echo "Could not unlock Secret Service" >&2; exit 1; }
cleanup
trap - EXIT
mkdir -p "$HOME/.local/share/accordcode/connections"
args=(serve --storage "$HOME/.local/share/accordcode/connections" --cwd "$workspace" --host 127.0.0.1 --port 8787 --sandbox workspace-write)
[[ "$network" == yes ]] || args+=(--no-network)
echo "Local Linux workspace: $workspace"
echo "Connect Android to http://127.0.0.1:8787 using the token printed below."
exec "$HOME/.local/bin/accordcode" "${args[@]}"
