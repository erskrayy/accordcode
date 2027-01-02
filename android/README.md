# AccordCode Work — Android 0.0.1

> **Release paused.** Android is archived development work for now; no APKs or signed Android update statements are published. The following instructions are historical/private QA only.
> Current private Android 10037 QA: [native provider protocols and OAuth](PROVIDERS-10037.md), based on the [unified client and execution-only workspace](UNIFIED-CLIENT.md). The 10035 independent-chat instructions and older launcher instructions are historical.

> This source targets the existing stable application ID. See [release signing and Android continuity](../docs/release-trust.md) before upgrading. Keep 1.x data and the separate harness QA installation intact.
>
> Standalone Linux: see [EMBEDDED-LINUX.md](EMBEDDED-LINUX.md). The instructions below describe the legacy 1.0.0 remote/manual-Termux launcher.

The Android app is a compact native workspace launcher for the same Work
frontend and Rust engine used by the desktop. It is **not** an Android API
chatbot, a second agent implementation, or a provider-account scraper. The
APK contains no models, credentials, Linux filesystem image or agent runtime.

- Workspaces: add, edit, open and forget an engine connection, and reconnect to
  saved work on the same engine. The Work interface is served by that engine:
  task history, model selection, streaming transcript, tool approvals, stop,
  slash commands and settings.
- Phone and remote work are separate: the phone list is a list of **explicit
  engine connections**, not a device-wide file browser. The project folder
  is selected on the engine, and each new local VM project should have its
  own storage and work root. This app does not sync or mirror files.
- The APK needs Android 8.0+ and an updated Android System WebView. The work
  UI uses modern web features, so Android/WebView builds too old for the
  shared frontend will need updating.
- Android has only the Internet permission; no all-files access, root,
  contacts, microphone, background service or Android package installation
  permissions. The document picker lets the user select one readable text
  document (maximum 32 KiB) to include in a prompt. A selected document is
  sent to the connected engine/model only if the user submits the prompt.

## 1. Work on this phone (optional local virtual machine)

Install Termux from its official release channel, not an unknown repackaged APK.
Use the [Linux VM setup](../mobile-linux/README.md) separately. It runs a real
Linux guest with its own virtual disk, rather than attempting to grant Android
root or pretending PRoot provides mount/network namespace isolation.

When the VM setup is ready, the Termux-side flow is:

```sh
cd accordcode/mobile-linux
python vm.py init
python vm.py start
python vm.py build-engine
python vm.py serve
```

See the VM README for exact package prerequisites, ARM64 engine binary import,
guest keyring setup, project selection and limitations. The VM's launcher
provides a loopback service and token. In Android, choose **Add phone
workspace**, enter a label, `http://127.0.0.1:8787` (or the actual forwarded
port), and that fresh server token. The port is device-local, not globally
isolated to this app: only start trusted runtimes, keep the guest's own
authentication enabled and stop them when finished. Do not expose the raw
backend to your network. Starting the UI never starts or installs Linux
automatically.

The real Linux guest's supported sandbox is required for shell, LSP and MCP;
the app does not add a PRoot/no-sandbox bypass. VM performance and Android
background process retention depend on phone CPU/RAM, OS and battery settings.
Android closing the UI does not stop work in Termux; Android itself may still
suspend/kill Termux processes. Keep Termux visible during provisioning and
test on your device.

## 2. Work on an existing Linux PC or VPS

Start an engine for the selected folder on a trusted Linux host, using the
normal `accordcode serve` CLI and its existing permission controls. See the
[platform API](../docs/platform.md). The engine binds to loopback by design.
For remote access, use a trusted HTTPS transport whose certificate verifies
on Android, or a local authenticated tunnel forwarding to `127.0.0.1`.
Do not expose an unauthenticated service or use a plaintext network endpoint.

Create a one-time code on the administrator machine using the existing
`accordcode remote ... pair-code` command. Choose **Pair with PC or VPS**.
The phone obtains a device token via `/api/v1/devices/pair`; the workspace
remains **Awaiting approval** until the administrator approves it separately.
Approve file access only if desired. Press **Check again** to open Work.
Read-only devices cannot send write-mode requests and devices do not get
admin-only connection-management routes. For a trusted local admin
engine, use its server token directly; for remote access prefer pairing.

## Security and lifecycle

- Endpoint entries are app-private; server tokens are encrypted with
  Android Keystore AES-GCM, with the project ID and exact origin bound as
  authenticated data. Provider API keys are not requested by the launcher.
- Native API calls do not follow redirects. HTTPS uses Android's standard
  system trust roots and certificate verification; no trust-all certificate
  code. Only HTTP on literal `127.0.0.1` is accepted.
- The selected engine's frontend is trusted; the embedded WebView is locked
  to that origin, with no JavaScript-to-native bridge, file URL access,
  camera/location permission or external navigation. Its boot token lives
  in the URL **fragment**, not the HTTP query or pathname; the existing frontend consumes
  it and replaces the bootstrap URL, then uses Bearer-authenticated requests. Invalid or expired tokens require reconnecting. The app does
  not guarantee sandboxing of a malicious frontend hosted on a trusted origin.
- **Forget workspace** removes the Android-side saved credential; it does
  not delete server data or revoke the device. The administrator must revoke
  paired tokens remotely. A changed origin requires a fresh token.
- Exit to Workspaces preserves server-side sessions/tasks; it does not stop
  generation. Stop active work using the Work UI. A locally killed Android
  process cannot guarantee that remote generation has stopped.
- Provider connection setup and choosing actual Linux root folders are
  performed in the trusted Linux engine environment. Desktop-only host
  menus are not emulated on Android. Only explicitly selected local text
  attachments get a temporary document-picker grant.

## App updates

The Workspaces settings menu and opened-workspace details expose **Check
updates**. A lightweight optional check runs at most once daily when the
app starts; toggle it from Workspaces settings. It reads public release
metadata from the official `erskrayy/accordcode` GitHub repository over
HTTPS, with no user token. Only a non-draft release with the exact official
`AccordCode-Android-<version>.apk` asset, uploaded state and matching
GitHub release/download paths is eligible. Tags such as `0.0.1`,
`v0.0.1` and `android-v0.0.1` are recognized; only stable 0.0.x
releases qualify. The APK digest and size must match a fresh owner-signed statement at the exact release path. The statement also binds the installed package, certificate, versionCode and build. A distribution without pinned keys cannot offer updates. If no official Android APK is found or the network
check fails, the app reports that instead of assuming it is current.

The user explicitly opens the verified release page in a browser and
decides whether to download/install. There is no automatic APK installation,
signature bypass, or APK download in the background. Compatible updates
need the same signing identity. The Android application and Linux engine
share version 0.0.1. Remote engines update separately.

## Build

A dependency-free Java native launcher: just installed Android SDK, JDK 17+,
and standard shell utilities (`bash`, `zip`, `sha256sum`). No Gradle wrapper
downloads or bundled third-party code.

```sh
# In an installed SDK
sdkmanager 'platforms;android-35' 'build-tools;35.0.0'
ANDROID_SDK_ROOT="$HOME/Android/Sdk" ./android/build.sh
```

Output: `android/build/AccordCode.apk`. `apksigner verify` and zipalign
verification are part of the build. The default APK uses a generated
**development key** kept under the ignored build directory. Retain it if
you want to install subsequent builds over this test copy. For publication or
upgrades under your own trusted identity, provide your protected signing
keystore, alias, prior signed APK and independently verified certificate using the [release procedure](../docs/release-trust.md). Use `ACCORD_ANDROID_RELEASE=1` to enforce these requirements. Never commit/share the key or passwords. No production signing
is performed here.

Install onto an authorized connected Android test device:
```sh
adb install -r android/build/AccordCode.apk
adb shell am start -n su.accordcode.agent/su.accordcode.work.MainActivity
```

## Tests

```sh
./android/tests/host.sh
# Optional API fixture with an installed org.json implementation:
JSON_JAR=/path/to/org.json.jar ./android/tests/host.sh
```

Version/URL tests cover semver preview precedence and official release/asset identity, including no-release cases. Endpoint tests verify canonical origins, loopback-only cleartext, cross-origin
denial and encoded bootstrap fragments. API tests exercise the pairing body,
pending authorization status, malformed/space-containing tokens, no redirect
follow-through, and response limits against a disposable loopback fixture.
They never request a live model or real API credential. APK construction,
signature verification and test results are recorded by the delivery agent;
physical phone Linux performance and device lifecycle require real-device
validation.

On a dedicated, fully booted Android emulator, the optional end-to-end UI
smoke installs and clears only this test APK, starts an isolated real Rust
engine with dummy metadata, checks the native launcher, reconnect and
device pairing/approval via adb, and can capture screenshots:

```sh
python3 android/tests/emulator_smoke.py --engine target/debug/accordcode \
  --serial emulator-5554 --screenshots /tmp/accord-android-shots
```

This smoke does not call a model or prove VM shell execution. It must not
be run against a phone/emulator containing the user's existing AccordCode data.

## Release 0.0.1

AccordCode Agent 0.0.1 (versionCode 10010) uses a new signing certificate and application ID `su.accordcode.agent`. The Java namespace remains `su.accordcode.work`. The new APK cannot update the 1.x app in place. Projects, settings and sessions remain in the old app. Future updates must retain the new application ID and signing certificate and increase versionCode.

## Native Linux setup and connection (0.0.1)
The launcher exposes phone Linux and PC/VPS pairing as distinct entries rather than a shared token/pairing switch. Phone Linux accepts only loopback addresses (127.0.0.1); remote access uses scoped device pairing and a trusted HTTPS endpoint. Pairing accepts the server's eight-character hexadecimal code and normalizes capitalization. Pending approval stays in one dialog, checks periodically for a limited period, and allows manual retry.

The Android UI uses its built-in Debian installation only. The former manual Termux setup is no longer exposed. The optional standalone Linux tooling remains in the repository for developers.

### Fast Linux boot

First-time setup uses NoCloud with a fixed private IPv4 address on the
QEMU slirp network, and only the required cloud-init modules. After initial
provisioning, a verified, root-owned, persistent systemd boot service runs
the same read-only seed repair script on each start. Cloud-init is disabled
only when the durable launcher is enabled and persistent network config
exists. Existing disks are never replaced. Older seeds are migrated with
the existing verified Repair mechanism.

A fast QA build may optionally bundle a clean pre-provisioned qcow2 plus
the exact pinned offline Debian package archive. Both are checked against
the APK-pinned base and engine digest; the package archive is reverified
member-by-member. The normal APK without these assets downloads the
official Debian image as before. The prepared image is used only for an
installation with no existing disk.

Host ARM64 QEMU TCG validation: ordinary packaged-dependency first boot
102.9s, subsequent boot 24.7s (previous 33.5s), repair 28.4s. Fresh prepared
image 26.9s and subsequent boot 25.2s. Both preserve authenticated session
state; no cloud-init on the fast path. These are host timings, not claims
about phone hardware.

### Android skins and background operation

The Android client targets standard Android APIs (minimum API 26) and does not
gate the Linux VM on device brand, MIUI/HyperOS, Samsung One UI or a specific
launcher. Starting Linux is user-initiated in a foreground activity and uses a
foreground service with a bounded setup wake lock. Android 13+ notification
permission is optional: if declined, the app still provides its own Stop action.
If Android refuses mandatory foreground promotion, no new VM worker starts;
the app shows a retryable status without deleting disks or saved credentials.

Android and OEM power policies may still interrupt foreground processes,
particularly with aggressive background restrictions. If the standard
`isBackgroundRestricted` signal is true, the runtime screen provides a link
to Android's app settings; otherwise a false result does not guarantee that
vendor restrictions are absent. If Linux stops unexpectedly after locking the
screen, review this app's battery/background policy in Android Settings
(the exact labels differ by skin). AccordCode does not request a battery
optimization exemption, auto-start at boot, use undocumented manufacturer
intents or alter the user's battery settings. Ordinary running guests do not
hold the initial setup wake lock.

Host tests exercise permission-denial, stale preference and foreground-service
failure paths; physical HyperOS and One UI device testing is still required
to verify their background and thermal behavior.

### Android shell build 10030
This is an Android-only shell update over the signed QA 10029 APK. The embedded
Debian engine (build 10029), prepared image, native libraries and firmware are
unchanged. Back dismisses open dialogs, pickers, command suggestions and drawer
before leaving a workspace; leaving with unsent drafts requires confirmation.
The compact context control shows measured token counts and the known limit,
including unknown values, without inventing estimates. Settings exposes the
actual Android versionCode independently of the Debian engine build.

For a reproducible QA build, stage the immutable payload from the independently
verified 10029 QA APK and preserve the package and QA certificate, as described
in the release procedure. Never re-sign as production or replace the engine
marker solely to match the Android shell versionCode.

For the private QA variant, copy this source tree to a clean staging directory,
then run `python3 android/restore-qa-10029-payload.py /path/to/10029-QA.apk /path/to/staging`.
Set the staging manifest's package to `su.accordcode.agent.harnessqa` and name to
`0.0.1-qa` (keep versionCode 10030), and use the established owner QA signing
configuration. The script only accepts the exact previously verified 10029 QA
APK and refuses conflicting runtime files. It does not retrieve signing keys.
