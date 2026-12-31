#!/usr/bin/env bash
# GitHub-hosted Ubuntu runner only. Use distro-provided sandbox permissions;
# never disable AppArmor or the kernel restriction globally.
set -euo pipefail
sudo apt-get update
sudo apt-get install -y ripgrep bubblewrap poppler-utils util-linux apparmor-profiles apparmor-utils
probe() {
  /usr/bin/bwrap --unshare-all --die-with-parent --new-session --ro-bind / / \
    --proc /proc --dev /dev -- /bin/true
}
if ! probe; then
  restriction=/proc/sys/kernel/apparmor_restrict_unprivileged_userns
  profile=/usr/share/apparmor/extra-profiles/bwrap-userns-restrict
  # Official Ubuntu 24.04 updates include this application-specific profile.
  # Load it into this ephemeral CI runner, not any user installation.
  if [ -r "$restriction" ] && [ "$(cat "$restriction")" = 1 ] && [ -f "$profile" ]; then
    sudo apparmor_parser -r "$profile"
  fi
  if ! probe; then
    echo "::error::Runner cannot create the required isolated namespaces; sandbox tests must not be bypassed."
    exit 1
  fi
fi
