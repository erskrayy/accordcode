# Standalone Linux (Android 1.0.2)

AccordCode runs a real Debian 13 ARM64 VM through QEMU TCG in private Android
app storage. No Termux, root, additional APK, broad storage permission or
Termux RUN_COMMAND permission is needed. Remote pairing and a distinct optional
manual Termux workflow remain available.

1. Tap **This phone → Install Linux**. The confirmation gives the exact
   download size. Wi-Fi is recommended. You need at least 2 GiB free for the
   initial install; the private disk can grow to 8 GiB.
2. The APK includes a fixed official Debian cloud image URI, size and SHA-512
   together with the ARM64 package closure derived from Debian's signed APT
   indexes. The image and each dependency are downloaded over HTTPS, checked
   byte-for-byte against the packaged manifest, then assembled into a verified
   FAT16 NoCloud seed. The bundled AccordCode engine is also checked against
   the immutable APK checksum. Missing files or checksum mismatches fail
   closed. Direct Debian pool files unavailable on the mirror can use their
   pinned official snapshot URLs, still checked by SHA-256 and size.
3. Cancelled/interrupted downloads retain private partial files. Retrying
   resumes via HTTP Range when available; a server that ignores Range safely
   restarts that file. Nothing is used until the entire artifact digest
   matches. First boot installs dependencies **offline** from verified local
   packages; there is no second guest package download. Provider connections
   still require the intended network access when used.
4. When the guest passes authenticated health checks, the launcher opens
   its workspace automatically. A native model connection form handles the
   API key without forwarding it to the web UI.
5. On Android 13+, choose whether to allow notifications. With permission,
   the Android notification shade shows ongoing Linux status and a
   **Stop Linux** action; tapping the notification opens the local workspace.
   Declining permission does not block Linux: stop it from **This phone** or
   enable notifications in Android settings. Android OS policies may still
   restrict background operation. Linux stops via guest poweroff where
   possible; forced shutdown of an unresponsive VM can risk dirty guest data.

## Updates and existing projects

Android 1.0.2 (versionCode 10003) upgrades the same prior signed package,
including the 1.0.2 preview (versionCode 10002). **Stop Linux before
installing an APK update**, including manually installing a downloaded APK.
Android package replacement can kill active app processes.

The VM's mutable `disk.qcow2`, seed identity, guest keyring password in
Android Keystore, and project contents are **not replaced** on app updates.
Previously installed preview guests keep their existing Linux engine and seed;
the updated APK explicitly labels them as preserved environments, rather than
rerunning cloud-init and risking guest state. The pinned/offline first-run
workflow applies to fresh environments. No automatic in-place guest engine
or distro migration is promised by this release. Old Termux workspaces remain
inside Termux's own app-private storage; Android does not permit AccordCode to
silently copy another app's private files. Existing workspace connections and
the optional manual Termux route remain available. New built-in Debian
environments are separate from those projects.

Removing a connection from the list does not remove its project files.
Android uninstall or clearing app storage **does** remove the private VM disk.

The APK includes Android/Bionic QEMU executables, native dependency libraries
and firmware assets for the supported host ABIs. Without this bundle an
embedded VM is explicitly unavailable, not simulated. The ARM64 guest uses
CPU emulation on compatible Android 8+ devices, allocating RAM based on
device memory. First boot can take minutes; performance varies by phone.

The host forward binds only to `127.0.0.1:8787`; the guest bridge forwards
to the guest's own loopback. The token is generated per boot; the persistent
keyring password is encrypted using Android Keystore. Credentials cross an
app-private UNIX socket and virtio serial channel, never QEMU arguments or seed
files. The API requires authentication including for loopback requests.

The official download lock and signed-index provenance are documented in
[`android-linux/guest`](../android-linux/guest/README.md). The application
downloads the original Debian packages directly from official mirrors/snapshot
URLs; no third-party Debian package image or credentials are distributed in
the APK.

Release builds require `ACCORD_REQUIRE_EMBEDDED_LINUX=1` and
`ACCORD_REQUIRE_HEADLESS_JACK_SHIM=1`, the pinned manifest,
engine asset and checksum, verified firmware/native payload and both host ABIs.
Run deterministic tests with `android/tests/host.sh`; verify the signed APK
using `android/tests/verify_release_apk.py` and actual Android guest boot tests
separately. Distribution must include the QEMU and dependency
license/source obligations described in `android/native-qemu`.

## Linux setup recovery (Android 1.0.3)

Android 1.0.3 (versionCode 10004) shows actual QEMU boot, Debian guest startup,
offline package validation/installation and engine startup as separate phases,
with elapsed time. Structured guest progress replaces boot-only milestones.
This historical release used a 15-minute guest inactivity and 90-minute total
limit. Current limits are documented below.
Keep the app open if possible; while initial setup is active in the foreground
the screen stays awake, and a timed partial wake lock prevents CPU suspension
for setup (released at Ready, Stop or failure). Ordinary established VM
sessions do not retain the setup wake lock.

Updating from 1.0.2 preserves the mutable virtual disk, projects and keyring.
A compatible prior stable installation without an authenticated-ready marker
rebuilds its read-only NoCloud seed once from the existing verified package
archive, without downloading it again. The host validates the old immutable
manifest, image identity marker, metadata/instance ID, every archived package
and the engine against the signed APK's pins. Only guest startup scripts are
replaced. The original seed is kept until authenticated Ready and the
replacement is hashed and atomically installed. The **Repair Linux bootstrap**
button is available with a stopped compatible VM. If validation or backup
fails, the original disk/seed are preserved; this repair does not erase
projects, reset data, or reformat a Linux disk.

Older preview seeds without the offline package archive remain untouched and
are not eligible for this repair. Guest progress sent by older installed
engines may be less detailed; the authenticated legacy startup protocol is
still supported. The hotfix does not promise a particular boot speed on every
Android phone or change the CPU emulation model.

## Android local-socket and shutdown hotfix (1.0.4)

Android's native `LocalSocket` implementation may report a receive timeout
as a plain `IOException` (native `EAGAIN`) instead of
`SocketTimeoutException`. That caused the 1.0.3 guest reader to abort on the
first quiet boot interval on affected devices. Android 1.0.4 polls the actual
private descriptor with `Os.poll`, generates an explicit idle timeout only
when no data is ready, and preserves partially received protocol lines.
EOF, closed descriptors and I/O errors remain errors; they are not swallowed
as harmless timeouts.

Failures report a fixed setup stage/code with no raw private paths or guest
logs, and the latest safe failure is retained across an app restart. The VM
worker is the sole QEMU shutdown owner. Stop requests cancel setup without
holding the lifecycle monitor, the notification shows the remaining graceful
shutdown time, and the original error remains visible after shutdown. The
existing 60s grace period protects package-manager/filesystem writes; no
second caller independently terminates the VM. If forced shutdown is necessary
the notification stays present until the owned process actually exits.

Version 1.0.4 (10005) is an in-place Android APK update: no project, disk,
keyring, seed, package manifest or CPU-emulation model changes are required.

### DeepSeek Flash connection

For the official DeepSeek API, use **OpenAI Chat Completions**, base URL
`https://api.deepseek.com`, model ID `deepseek-flash`. The provider's model
discovery check does not generate a response or validate the account's
inference balance.

The official DeepSeek Chat Completions endpoint expects `max_tokens` and
requires the precise prior reasoning content for thinking-mode requests
carrying tools (see [DeepSeek Thinking Mode](https://api-docs.deepseek.com/guides/thinking_mode/)).
AccordCode's provider-neutral history does not currently replay this
provider-specific reasoning state. Coding/tool-enabled requests therefore
use explicit DeepSeek non-thinking compatibility; the tool loop still works,
and text-only requests retain provider-native thinking. Other provider
endpoints are unaffected.

### Future 1.0.6: private DeepSeek same-turn reasoning replay

The official DeepSeek Chat Completions tool-loop contract requires exact
prior assistant `reasoning_content` when thinking is enabled. The 1.0.6
engine can retain that field privately for a **fresh live tool turn** and
replay it only to the same authenticated official endpoint, unchanged model,
credential, system/tool scope and exact preceding message history.

The gateway holds opaque receipts on the individual agent run's stack; no
session schema, database, provider-neutral message or tool-input format gains
a reasoning field. The **raw DeepSeek reasoning for this replay path is not
shown or saved in the transcript**. The UI receives a private-thinking
indicator instead, and provider usage still supplies actual reasoning-token
statistics where available. Exact upstream reasoning is put only in the
assistant message's top-level wire field. Private storage and temporary wire
JSON are wiped on drop (normal TLS/network/parser buffers are transient; this
is not a guarantee against privileged process-memory inspection).

A new run that already contains assistant history, a resumed/restarted VM,
history compaction, modified messages, changed model/endpoint/credential or
tool scope, incomplete response, malformed tool arguments, cancellation,
or a replay size limit will use explicit DeepSeek non-thinking compatibility.
It will not invent or reconstruct missing reasoning. Text-only calls retain
provider-native thinking, and other providers' contracts are unchanged.


## ARM64 TCG boot recovery and diagnostics (0.0.1 candidate)

A live QEMU PID and an open host `boot.sock` mean only that the hypervisor
started; neither proves the kernel mounted its root, that NoCloud found the
seed, or that the unprivileged runtime can open its virtio port. Nonlegacy
VMs use the explicit `virt,gic-version=2` machine, `cortex-a72` ARMv8-A CPU
and two vCPUs with `tcg,thread=multi,split-wx=on`, plus explicit root-device
boot priority. This avoids the ever-changing `max` feature set (including
optional SVE/SME/PAuth) and does not require `/dev/kvm`. Automatic RAM now
obeys the same live Android low-memory limit as manual RAM. The previously
supported legacy preview VM machine/CPU remains unchanged.

The official genericcloud qcow2 is UEFI/GRUB-booted; no separate kernel/initrd
are present. Do not add `-append` to this command or guess `root=/dev/vda1`:
QEMU accepts kernel command-line overrides only with `-kernel`, and the
actual root partition/UUID must come from the verified image. The QEMU PL011
serial console is separate from the private JSON `accordcode.bootstrap`
virtio channel. Guest `qemu-guest-agent` is neither required nor used.
If a developer has extracted the **matching** Debian ARM64 kernel/initrd and
verified the root UUID from the pinned cloud image, a separate, disposable
QEMU TCG diagnosis may use `-kernel <kernel> -initrd <initrd> -append
"root=UUID=<verified-root> ro console=ttyAMA0 earlycon=pl011,0x09000000"` and
redirect `-serial stdio` to a local log. Use a disposable copy/snapshot only;
never boot the user's live qcow2 twice. `earlycon` is the ARM64 early-console
facility; this path is intentionally not forced on the production UEFI boot.

Tap **Copy Linux diagnostics** in the Linux dialog after a failed boot. The
bounded 32 KiB private `boot-diagnostics.txt` trace contains monotonic
milestones (EFI loader/kernel/root/init/virtio/NoCloud/bootcmd, socket and
actual JSON phase) and fixed failure enums. The separate 64 KiB
`boot-kernel.log` captures only allowlisted timestamped early-kernel PL011
lines (kernel/machine, firmware, CPU/memory, virtio, mounted root, init,
panic), drops sensitive-looking or control-bearing lines, redacts long hex
values and stops at systemd/structured guest progress. The copy action
provides both logs; they stay app-private until the user explicitly copies.
New boots replace the previous logs. The application never persists or
copies arbitrary post-boot stdout, credential-channel JSON, provider logs,
command-line/boot arguments or keyring secrets.
Current startup budgets are monotonic: initial setup 35 minutes total,
established guest 12 minutes total, including at most 20 / 8 minutes in the
guest handshake, respectively. Host stages have independent budgets (15 minutes
for each download stage, 6 minutes for seed verification/assembly, 5 minutes
for disk preparation, 90 seconds for QEMU socket/recovery, 3 minutes for
handshake/engine startup, 2 minutes for authenticated health). Guest inactivity
is limited to 4 minutes, or 6 during dpkg configuration; repeated phase/percent
heartbeats do not renew it. Timeout preserves disk and verified cache, and the
worker shuts down its QEMU instance before allowing another attempt. If the OS
will not release the process, Android Force stop (not Clear storage) is offered.

Auto-start is available from the visible app only, defaulting on after an
explicit installation has become authenticated and ready. It respects a saved
opt-out and requires an installed, previously authenticated guest. It is not a
device-boot trigger; failed runs require explicit retry. The native chat remains
independent of Linux startup. Stop Linux also disables automatic restart until
the user enables it again.

Fresh NoCloud bootcmd now queues local provisioning after the guest user
creation stage instead of pulling in cloud-final/network-online solely for
an offline package install. It waits boundedly for the exact named virtio
character device and the CIDATA block device; fixed serial markers explicitly
report missing/incorrectly owned bootstrap ports. The provisioning worker
verifies udev assigned the named port to the unprivileged runtime before
committing its marker. Existing cached cloud-init launchers keep the same
instance ID and retry the current verified seed worker after the original
launcher runs. If installed support files differ but the engine hash is
unchanged, Repair rebuilds the read-only seed and the guest uses the same
rollback transaction as engine migration; the host waits for the signed
APK's expected bootstrap script digest before sending credentials. A durable
engine/bootstrap repair marker survives Android process death until health,
and a same-engine journal commit receipt proves actual health before old
support files are retired. The embedded runtime waits for the expected
private NAT address with a bounded bind retry, not a network-online target.
Repair never deletes an existing guest disk or resets
cloud-init. A cache that stalls before its old launcher's bootcmd cannot be
fixed just by replacing the seed; the compatibility machine and diagnostic
trace are the first safe steps in that case. No hardware-specific root cause
is proven without a physical-device boot trace.
