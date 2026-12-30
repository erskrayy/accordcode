# AccordCode Android 1.0.7 startup compatibility hotfix

Reported on HyperOS when upgrading directly from 1.0.4 to 1.0.6: the application closes immediately. No device stack trace was provided; the precise phone-specific exception is not yet established. This is a targeted defensive update, not a claim that the original failure has been reproduced.

Changes:
- Never feed older app versions' transient Activity view-state back into the newly built activity; persistent workspaces/credentials/VM data are untouched.
- Read startup preferences by type rather than throwing `ClassCastException` on legacy or invalid values; do not erase or overwrite workspace records.
- Avoid the newly added pre-attachment WindowInsetsController path, make cosmetic bar/ripple calls nonfatal, and provide a simple stock Android compatibility theme if the OEM UI throws.
- Show a bounded, redacted startup recovery screen and copyable exception class/first AccordCode stack frame if startup still fails. No exception message, credential, arbitrary file path, or URL is shown.
- Optional compatibility screen appearance can be turned off from Settings; normal Material interface remains the default.

Upgrade: same package `su.accordcode.work`, versionCode 10008, same original APK signing certificate. Install over 1.0.6, do not uninstall or clear data. If the old Linux process may still be running, stop it normally if possible. The new launcher does not delete or migrate the disk, projects or API credentials. Native QEMU/firmware and bundled Debian engine bytes were copied from the verified published 1.0.6 APK and checked against their manifests. The Linux engine and harnesses were not changed.

Verification: 303 host Java checks/assertions passed, including new legacy preference tests. APK rebuilt with official Android SDK 35/JDK 21; original certificate, 16 KiB alignment, both ABIs, QEMU/firmware and 106 Debian artifact pins verified by project release verifier. A physical HyperOS test remains required. Emulator software boot attempted; no success claimed until actually observed.
