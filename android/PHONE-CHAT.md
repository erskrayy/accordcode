# AccordCode Android: independent phone chat (10035 private QA)

Open the app and use **Phone chat** without waiting for Debian. The first chat
requires a phone-specific API profile: display name, exact HTTPS OpenAI-compatible
API base URL, explicit model ID and its key. This is separate from the Linux
workspace, remote workspaces and ChatGPT/Claude account sign-ins. It does not
copy credentials from those environments, silently switch accounts, execute
tools, or submit anything automatically. Conversation history and drafts remain
on the phone in Android Keystore-protected app-private storage. Streaming text
is bounded, stoppable and never retried automatically.

Workspaces and Linux remain separate, accessible from the home header. Already
installed and previously authenticated Linux starts in the foreground-service
background on app launch by default, unless disabled manually or the last
attempt failed. Initial setup still requires explicit approval; no surprise
download or disk reset. A retry or cancellation is explicit. Linux startup does
not navigate away from an active phone conversation. Guest environment has
bounded overall and phase deadlines and preserves its private disk on failure.
Android OS/OEM power restrictions still apply.

Once the guest is running, its Workspaces view contains the full coding agent,
shared settings, MCP, Git and tool permissions. Phone chat is text-only; it
does not impersonate a coding agent, provide fake token/price metrics or execute
commands. The guest engine is compiled from the combined OLED/MCP QA source.

## Installation and verification
Private QA package is `su.accordcode.agent.harnessqa`, versionCode 10035,
versionName 0.0.1-qa, with the same verified QA signing certificate as
10020/10027/10029/10030. Production package and public GitHub releases are not
changed. Stop Linux in the old application before installing the QA APK over
the existing QA app. Never clear app storage or uninstall just to update: that
would remove the private guest disk and local secrets. Older trusted QA engine
hashes have been explicitly pinned for verified in-place seed migration.

Reproducible source, official SDK 35/JDK21 build and host tests are included.
The large verified QEMU native libraries, firmware and pinned Debian package
payload are distributed in the signed APK, not duplicated in the source tar.
For this exact QA, `restore-qa-10035-payload.py` stages the immutable payload
from the delivered signed 10035 APK after checking its pinned entire SHA256.
This allows rebuilding the signed QA package without recompiling QEMU or
regenerating the prepared Debian disk. Use a fresh extracted source tree.
`restore-qa-10030-payload.py` stages the known signed previous payload in a
fresh source tree. The new ARM64 engine must be built from this source, and the
prepared image must be updated so its internal root-owned engine and
provisioned-v1 SHA256 marker both match it; do not merely edit a manifest.
The integration checked the root filesystem with e2fsck, read back the exact
new binary/marker, verified qemu-img check and raw/QCOW2 compare, and generated
the signed manifest. See qa/android-boot for exact integrity and QEMU checks.
Use `android/build.sh`, set the verified previous QA APK and certificate pin,
and preserve the existing QA signing identity. No signing key is included.

For a QA build, run `android/build-qa-10035.sh` after the payload is staged and signing prerequisites are set. It uses the checked QA manifest; equivalently, set the staging manifest package to `su.accordcode.agent.harnessqa`, versionCode to 10035 and versionName to 0.0.1-qa (production app ID is retained in the source manifest).
