# AccordCode 0.0.1 Android instrumentation (QA sources only)

Apply from source root: `git apply --check /path/AccordCode-0.0.1-android-instrumentation.patch && git apply /path/AccordCode-0.0.1-android-instrumentation.patch`. All files are new under `qa/android-instrumentation`. Intended source: 3f0007ba0941b34e42d60cc467db11781f283dc0, final QA manifest target `su.accordcode.agent.harnessqa`, version codes 10016 (original), 10017 (Duo merged), and 10018 (current; default), not the placeholder source manifest. Set `QA_TARGET_VERSION_CODE=10016` explicitly only for the original test build. Can apply alongside the prior host patch in either order; nothing builds or modifies AccordCode. Document whether testing the original or merged host and record the exact input APK SHA-256 and device fingerprint.

## Build and independent host validation

Requires JDK 21, Linux Android SDK Platform 35 (r02), Android Build Tools 36.0.0, Python 3 and bash. No external API or dependency repositories are used by the build. With local SDK/JDK already present:

```sh
export JAVA_HOME=/path/to/jdk-21
export ANDROID_JAR="$ANDROID_HOME/platforms/android-35/android.jar"
export BUILD_TOOLS="$ANDROID_HOME/build-tools/36.0.0"
out=$(mktemp -d)
bash qa/android-instrumentation/build-unsigned.sh "$out"
```

This runs 18 driver/oracle controls (synthetic adb/UI, including false-pass rejection) and 21 host fixture assertions (authentication gate; offline, drop after body receipt, and duplicate counter positive control), compiles the Java instrumentation and produces an **unsigned** test archive, not an installable QA release. No signing, keystore, APK install, target build, disk reset or external API invocation is included. The runner is in-process Android framework `Instrumentation`, uses `UiAutomation` for actual controls/windows and HTTP over loopback. Reflection reads the target Activity/VM identity and lifecycle state, and stages the synthetic VM state in the **duplicate-post test only**. It does not patch the production classes. A renamed private field or changed UI selector is a harness compatibility failure, not a skipped/passing behavior test.

## Run on a disposable working Android emulator

Use an unlocked phone/tablet emulator with software keyboard enabled (docked, not floating), stock English UI, API 30+; use API 32+ launcher supporting adjacent split for the split case. Isolate outbound networking at the lab boundary while retaining loopback. Start with **empty workspace records**, no accounts, no personal data, no active guest. Instrumentation refuses an active guest and nonempty workspace records; scripts never clear app data. QEMU/KVM host acceleration is recommended. Run app and instrumentation at matching signing identities already provided and installed by the owner/CI. Do **not** substitute a signer or use an unsigned build as an installable APK. No APK is signed by this patch.

```sh
export ANDROID_SERIAL=emulator-5554 QA_DISPOSABLE=YES QA_TARGET_VERSION_CODE=10018
adb -s "$ANDROID_SERIAL" devices -l
# Optional independent rotation smoke on already-installed app, no instrumentation APK needed:
python3 qa/android-instrumentation/adb-rotation.py
# Both target + compatible test runner preinstalled:
bash qa/android-instrumentation/run-existing.sh rotation split ime restore reconnect duplicate-post
# Separate, preprovisioned, offline ARM64 Android guest fixture (not mock guest):
QA_PRESEEDED_GUEST=YES bash qa/android-instrumentation/run-existing.sh guest-cycle
```

Do not use the above guest test on an owner's device. On a dedicated snapshot, start from an already-installed, stopped guest with no pending update or initial provisioning, notifications preauthorized, and at least one mock configured model so first-connection UI does not cover the workspace. Remove only synthetic workspace records from the *template* through the app UI before capturing the clean template. Reserve 8+ minutes for two genuine boot cycles. No test creates/downloads the guest, repairs a disk, sends mail, invokes a provider, or installs a native harness. For duplicate-post use a different template with **no** installed guest; port 8787 must be free. If the run is killed mid-case, discard/reset only the disposable AVD snapshot before reuse.

**Exit status:** 0 all selected cases passed, 1 assertion/runner/transport failure, 2 explicitly unavailable or missing prerequisite. Each instrumentation PASS requires a runner-emitted case-specific success marker; a generic `INSTRUMENTATION_CODE` is insufficient. No case is automatically downgraded to success. Cases run in separate instrumentation invocations. The active target task is replaced; settings/records touched by the instrumentation are restored on normal completion, but the emulator snapshot, including test-only key material and WebView cache, is disposable. External rotation smoke restores the two orientation settings on normal completion; it leaves the target visible.

| Case | What it proves if passed |
|---|---|
| rotation | Real portrait → landscape → portrait, window geometry changes, working add button, controls inside actual window bounds. Manifest handles orientation in-place; this is **not** a substitute for Activity recreation. |
| split | Launch Android Settings as an adjacent task. Requires actual multi-window mode, a smaller target, independent visible non-overlapping peer and app windows, and in-bounds controls on the real host. Unsupported launcher is UNAVAILABLE; no forced display-size proxy. |
| ime | On the pairing form SHOW actual docked IME, enter synthetic workspace text, check input and action buttons above IME window, dismiss and cancel. No live pairing. |
| restore | Real pair form → loopback API → encrypted saved record/WebView → explicit Activity.recreate() → new resumed Activity must reopen and reverify the same workspace **without** new pairing or tap. |
| reconnect | Same UI/API pairing; fixture returns HTTP 503; verify safe error, no stale browser; bring fixture online, explicit open recovers without pairing. Tests remote transport state, **not** an actual guest restart. |
| duplicate-post | Bind exclusive 127.0.0.1:8787 before injecting a synthetic local session; confirm Install via actual native controls, wait for the full authenticated request body, change screens, drop its ACK, revisit. If retry becomes active, tap it; wire counter must stay one and unknown-state warning persist. No genuine installer executes. |
| guest-cycle | Twice: use native Linux start, await ready, open actual workspace, explicitly stop and wait for cleared token. Each restart must rotate the VM session identity. Not satisfied by mocked VM flags. |

**Baseline expectations, not measured outcomes:** `restore` and `duplicate-post` assert the guarantees introduced by the prior host patch. They are intentionally eligible to fail on original 3f0007ba. The other cases target both. Run both APK variants in separate fresh snapshots, not by reinstalling over user data.

**Still device/lab checks:** instrumented real runtime on AOSP; HyperOS/One UI OEM force-stop/background restrictions, landscape gesture/cutout/three-button navigation and OEM floating keyboard; launcher split-divider drag/resize extremes; process-death/reboot recovery beyond Activity.recreate(); foreground-service notification and Android package-manager/signer continuity with real ARM64 payload. These are not inferred from compilation or loopback host tests.

### Process-death boundary, separate from Activity recreation
On a disposable isolated emulator only, provide a mock guest/engine in a separate process that survives actual Android process death, records a confirmed install request body, then deliberately drops its reply. After app process termination and reopening (confirm PID changed), reconnect to the same verified mock guest session, inspect reconciliation and attempt any enabled retry; assert no duplicate POST unless the user explicitly established a new guest session. Do not claim the existing in-memory reservation survives process death; the instrumentation duplicate-post case above covers only re-entry in the same process. If the local guest itself dies with the app, that is a separate scenario requiring its own session identity check.
