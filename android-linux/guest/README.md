# Embedded Debian ARM64 guest

The Android controller supplies a read-only CIDATA FAT16 seed and a writable
official Debian ARM64 cloud disk, with no host directory sharing. Seed root:

* `user-data`, `meta-data` (stable per-install instance-id; no secrets)
* `accordcode-linux-aarch64` and `engine.sha256` (one SHA256 record containing
  exactly the binary's basename; validated by the Android app and again by the guest)
* `provision.sh`, `accordcode-embedded.service`, `bootstrap.py`.

First boot does **not** require guest network access. Android fetches the
official archived Debian ARM64 genericcloud image and the exact package closure
using the immutable `runtime-manifest.json` bundled with the app. The seed has
two extra root files `debian-packages.json` (that same manifest) and
`debian-packages.tar` (USTAR flat regular-file .deb members). Android verifies
image SHA512/size and each package SHA256/size before writing the archive.
The guest independently verifies every archive member against its pin,
rejecting links/traversal, repeated, missing, extra, wrong-size or corrupt
members, then installs the local dependency closure using APT with
all remote package source lists disabled and a kernel-isolated network namespace.
APT 3.0 cannot combine explicit local .deb paths with `--no-download` (it loses
the absolute path); the isolated namespace instead enforces zero network
interfaces for APT and its child processes, while permitting local file acquisition. It never falls
back to guest package network downloads. Root-only package extraction cache is
removed after the attempt. If provisioning fails, the same instance retries
on next boot without deleting projects, connection configuration or keyrings.
Package installation is skipped if the required guest tools already exist.

## Source provenance and refreshing pins

Image: official Debian archived build 20261217-2695, verified against its
published SHA512SUMS with exact byte size. Package pins: 106 selected ARM64/all
.deb dependencies, 47,985,476 bytes, against the pristine archived image's
dpkg status using signed Debian trixie/trixie-updates/trixie-security main
indexes. `prepare_offline_manifest.py` verifies GPG signatures with the Debian
archive keyring, checks the decompressed package index bytes against their
SHA256 in signed InRelease, and validates each downloaded package against the
signed index before writing the manifest. Package sources are official
versioned Debian pool paths, with official snapshot content-addressed fallback
(the latter still requires matching SHA256 and size). No Debian package/image
binaries are distributed from this repository. To refresh, fetch a specific
official archived image and its SHA512SUMS, get its pristine dpkg status, update
APT lists from official signed Debian repositories, simulate and download the
closure for bubblewrap, gnome-keyring, libsecret-tools, dbus, python3, git, curl,
ca-certificates against that exact guest status, then run the manifest script.
Validate a fresh isolated guest boot, failed retry, and persistent reboot
before replacing the app asset. Snapshot availability depends on the official
archive; network errors before downloads complete remain retryable at the
Android host.

## Slow or interrupted first boot (1.0.3)

The existing Debian disk, saved connections, and keyring are kept on retry.
An updated app can replace the guest scripts in an unprovisioned CIDATA seed
without changing the cloud-init instance-id or redistributing packages. The
1.0.2 cached per-boot launcher mounts that seed and calls its current
`provision.sh`. Since that old launcher has a 15-minute start timeout, the
updated script queues a separate transient systemd worker **after** the parent
launcher exits and unmounts, then remounts CIDATA read-only for its own bounded
55-minute job. APT itself has a 45-minute timeout and real status-fd progress.
An interrupted dpkg configure is retried in the same network-isolated guest;
the root-owned completion marker is created only after all prerequisites
and the runtime service are installed. The successful marker skips setup
on later boots. No reimage, workspace deletion, or keyring reset is performed.

The private virtio channel carries bounded JSON `progress` messages with an
allowlisted `phase`: `boot`, `mount-seed`, `verifying-packages`,
`installing-packages`, `configuring-engine`, `starting-keyring`,
`starting-engine`. Optional integer `done`/`total` represent actual verified
archive count or real APT package-management percentage (0–100/100).
Periodic unchanged status during slow local package operations is a heartbeat,
not invented progress. Failure messages contain only a fixed code
(`seed`, `bundle`, `packages`, `configure`, `sandbox`, `keyring`,
`engine`, `protocol`), never command/exception output or secret values.
Legacy ready/accepted/running and generic failed messages remain valid for
already installed guests.

## Verified in-place engine migration (existing Android guest)

The Android host replaces only the engine binary/checksum and guest scripts in
the verified CIDATA seed. The cloud-init instance-id, exact Debian package
archive/manifest, guest disk, projects, provider connections and encrypted
keyring remain intact. Before boot the app durably records its expected engine
hash and preserves the previous verified seed. The new bootcmd probes the
installed root marker against the signed seed target every boot. Matching
markers skip package provisioning. A different target schedules the existing
root worker, which verifies/stages the new executable and copies the previous
engine, bootstrap, service and marker to a root-only durable rollback journal
before touching live files. The old service is stopped before atomic file
replacement; no APT reinstall or network access is required.

A new bootstrap announces `engine-upgrade-ready` with the actual installed
`engine_sha256` before `ready`; the host pending an upgrade ignores any
earlier old-runtime `ready`. While an upgrade transaction is pending, a
booted runtime without the root worker's expected-hash environment cannot
announce ready. After sandbox, Secret Service and authenticated admin health
checks, the new bootstrap sends a private public-digest readiness receipt to
the root worker. The worker commits the installed marker durably and writes
a root-owned acknowledgment; only then does bootstrap report `running`.
The host additionally checks the expected engine API version before clearing
its upgrade-pending marker. Normal new boots announce their installed digest
as well, allowing recovery if Android died after guest commit.

If new engine preflight or health fails, the previous runtime files and marker
are restored atomically; the old seed backup remains available. If the guest
loses power mid-swap, the next boot validates the rollback journal, restores
the previous runtime before retrying, or finalizes a marker that had already
been durably committed following verified health. Progress/error messages use
fixed enums `upgrading-engine`, `engine-upgrade-ready`, and `upgrade` only;
no provider secrets or raw command output are exposed. Do not erase the guest
disk or keyring to repair an upgrade.

## Guest handshake

Connect to the app-private QEMU UNIX socket mapped to virtio-port name
`accordcode.bootstrap`. Guest sends newline-terminated
`{"version":1,"status":"ready"}`, repeated until the host sends one
newline-terminated JSON record:
`{"version":1,"token":"<64 lowercase hex>","keyring":"<64 lowercase hex>","project":"MineFame"}`.
The token is random each boot. The keyring secret is stable per install,
stored securely by Android. Project names are 1–64 ASCII alphanumerics/dot/
underscore/hyphen, starting alphanumeric. Guest validates the record and replies
`accepted`, then `running` or generic `failed` in the same status JSON shape.
The Android host should not persist or log the token or keyring secret; each new
boot receives a new token. No handshake secret is part of the seed image.

The engine uses a regular unprivileged account, a checked workspace under
`/home/accord/Projects`, real Bubblewrap and disabled tool networking. The
keyring is unlocked through stdin and a real Secret Service round-trip is
required. Token file exists only in systemd's volatile private /run directory
and is immediately unlinked after API verification. The engine binds
127.0.0.1:8787; a bounded guest TCP bridge listens solely on QEMU NAT 10.0.2.15:8788.
Host forwarding must bind 127.0.0.1:8787 and forward to guest port 8788.
Admin authentication is verified before ready status. Health endpoint is
public to local clients; privileged API requires authorization.

## Verification

`python3 -m unittest -v test_bootstrap.py`: protocol validation and symlink
rejection (3 tests).

A disposable overlay of an ARM64 Debian 13 fixture with Debian packages
preinstalled booted using the Android controller's generated FAT16 CIDATA seed
and the real 0.1.6 ARM64 CLI. Cloud-init detected CIDATA, verified engine SHA256,
installed the guest service, and completed. The guest reported
ready → accepted → running, after the Bubblewrap probe, GNOME Secret Service
round-trip and /devices/me administrator validation. Health returned 200,
model listing without bearer returned 401, and listing with the per-boot bearer
returned 200 across hostfwd. The cloud sandbox disallows AF_UNIX bind, so the
test used a temporary localhost TCP chardev; Android uses the private UNIX
socket instead. The pristine-cloud-image package download path and actual
Android application must still be tested separately.

### Optional original agent CLIs (engine 0.0.1)
The signed Android APK supplies only the two original manager Python scripts
under its embedded guest assets, with a strict ordered SHA-256 manifest
(`harness.py`, `harness_pty.py`). Both scripts are verified and copied,
without executing them, to root-owned `/usr/local/lib/accordcode` mode 0755
with files mode 0644. Fresh provisioning performs this before enabling the
engine service; an existing guest performs it in the verified engine upgrade
transaction after stopping the service and before the new engine starts.
The two file replacements are individually atomic and fsynced. An interrupted
upgrade restores the old engine and leaves these new manager files inert;
only engine 0.0.1 exposes the optional harness API. No project files, keys,
home directories, package pins or credentials are changed by this stage.
The actual original CLI installation is optional, explicit and unprivileged
through the new API; provisioning never downloads or executes any CLI.


### Local provisioning startup (0.0.1 recovery candidate)

The new NoCloud bootcmd starts its bounded local provisioning unit after
cloud-init's initialization/user creation units, not after the unrelated
network-online/cloud-final jobs. It waits for the real `accordcode.bootstrap`
virtio character-device link and read-only CIDATA volume. Fixed PL011
markers distinguish bootcmd execution, the actual named port appearing, and
missing or incorrectly owned ports. Guest protocol failure code `port` is
mapped to a fixed host diagnostic; user content/paths/credentials are not
included. The worker refuses to commit provisioning until the virtio port
has the expected `accord:accord` ownership and mode 0600. The unprivileged
handshake tolerates expected, bounded udev/open races. No QEMU guest-agent
package is introduced, and neither repair nor migration alters cloud-init's
existing instance identity or replaces the writable disk.


The embedded runtime service uses `network.target` rather than a hard
`network-online.target` dependency; the guest waits up to 120 s for precisely
its expected slirp address (10.0.2.15) before opening the authenticated bridge.
No wildcard listener is introduced. Same-engine support-file repairs use
the rollback journal, record a separate durable health-commit receipt, and
announce the installed bootstrap script SHA256 with the existing engine hash.
The host verifies both against the immutable APK assets before giving an old
or repaired service the per-boot credentials on a repair/migration path.
The pending engine/bootstrap marker makes interruption during host seed
replacement retryable without accepting the stale script.

## Unified native chat execution broker

The Android native chat owns provider inference, drafts, and conversation
history. The embedded Linux guest starts the engine in `serve
--execution-only` mode, retaining the existing app-private engine storage,
workspace and keyring. It does not expose a parallel provider/chat session
API. Legacy guest sessions and saved connections are preserved on disk; the
native broker does not silently migrate or delete them.

The authenticated readiness check confirms the local execution capabilities
endpoint and exact guest workspace, but never changes workspace trust.
The owner must explicitly trust the selected workspace before tools are
available. Operations are bounded and one-use; file mutation, shell and
MCP actions require exact confirmation. File/Git/ordinary shell stay
within the selected workspace, shell network remains disabled. The older
full-access boot preference is not applied in execution-only mode. Enabled
owner-configured MCP uses its existing separately confirmed transport;
no server is started by boot or capabilities discovery. Health and native
harness/configuration management remain available. No provider inference
occurs in this mode.
