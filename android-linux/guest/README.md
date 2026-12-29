# Embedded Debian ARM64 guest

The Android controller supplies a read-only CIDATA FAT16 seed and a writable
official Debian ARM64 cloud disk, with no host directory sharing. Seed root:

* `user-data`, `meta-data` (stable per-install instance-id; no secrets)
* `accordcode-linux-aarch64` and `engine.sha256` (one SHA256 record containing
  exactly the binary's basename; validated by the Android app and again by the guest)
* `provision.sh`, `accordcode-embedded.service`, `bootstrap.py`.

First boot needs a reachable Debian archive if the packages checked by
`provision.sh` are not already installed. The bootcmd job retries each boot until
its root-owned success marker exists; apt retries are bounded and interrupted package
configuration is repaired without deleting workspaces, connections, or keyrings. No interactive Android terminal, password, SSH, or host directory
mount is needed. If dependencies cannot be installed, provisioning refuses
activation. For a fully offline future release, prepare a **fresh verified**
official Debian image in a disposable build VM, install these packages using
signed Debian repository metadata, then remove all build-only users, SSH host
and authorized keys, cloud-init instance state, logs, and machine-id before
converting to a release disk. The provisioning script skips package downloads when the necessary guest tools
are already installed. Never ship a development/test user's
disk overlay or keyring.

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
