# Standalone Android QEMU packaging (experimental)

This packages QEMU's native Android/Bionic executables and their actual ELF closure from
the upstream official Termux package repository, without installing the Termux app.
The unmodified original native dependency closure is an internal experiment and is
not the standalone preview payload. The preview uses the explicitly documented
headless-only JACK unavailability shim below; it still requires corresponding
source, notices and runtime verification. It is **not** an attempt to execute downloaded
files inside writable application data. The installed APK must package files under
`lib/arm64-v8a` and optionally `lib/x86_64`, with
`android:extractNativeLibs="true"`. Use target SDK >= 34 and no root or security-policy changes.

Run `prepare.sh CACHE OUTPUT [PATCHELF]`. Requires python3, GnuPG, curl, dpkg-deb,
readelf and patchelf. The copied Termux official public release key is pinned by
fingerprint CC72CF8BA7DBFA0182877D045A897D96E57CF20C. The downloaded InRelease must
validate; each Packages.gz SHA-256 must match a SHA-256 entry in InRelease; every
deb SHA-256 must match the signed index. Package scripts are never executed.
Retain the snapshot in CACHE for reproduction: a new live index is not an exact
reproduction and packages may be removed by the upstream rolling repository.
The tested package release was 1:11.1.4, snapshot Dec 29 2026 at 13:47:36 UTC.

Use:
- `new File(context.getApplicationInfo().nativeLibraryDir, "libaccordqemu.so")`
- similarly `libaccordqemuimg.so`
- set LD_LIBRARY_PATH to the installed nativeLibraryDir, HOME/TMPDIR to private app
  directories. Do not put any downloaded executable on LD_LIBRARY_PATH.
- Copy `assets/qemu-data/*` to a private data folder; they are firmware/data, not host
  executables. Explicit `-L <qemu-data>`, `-bios <qemu-data>/edk2-aarch64-code.fd`.
- `-machine virt -accel tcg,split-wx=on -cpu max -nodefaults -display none`.
- Explicit network, guest disk, serial, virtio serial port. Restrict host forwarding
  to loopback. Do not use KVM, root, PRoot, TAP or bridge-helper.
- Termux binaries contain some compile-time default paths in /data/data/com.termux:
  override QEMU user configurable paths with arguments and environment variables.
  libslirp's one NUL-terminated hardcoded resolv.conf string is replaced by
  ./resolv.conf (NUL-padded in-place, exact count validated), so the Android
  coordinator must write the current device resolver addresses to this file in its
  private VM working directory. Network functionality remains a release test.

## Original upstream closure and source obligations

The closure includes about 61 upstream packages (including LGPL/GPL and AGPL
components such as libdb). The owner map, shipped package metadata, verified
repository snapshot, firmware hash manifest and partial notices are retained in
the private payload. The exact upstream QEMU 11.1.4 tarball is verified against its
Termux recipe SHA-256 2ec793f6eb71425797906837e05f7539df2ba580810d5bcfcbb06f2dc9b07458.
The official Termux recipe/patch snapshot was c58a5738a11278f57d55631f2f4376562a598733
(verify package-version/revision and exact build inputs). Release must ship or make
available all **exact corresponding source** for each included copyleft file,
Termux patches, all required notices/licenses (including firmware), and sufficient
build/relink/install instructions. A list of URLs or the QEMU tarball alone is
not enough. A minimal QEMU source build without audio/SPICE/USB/network-library
features may drastically reduce both APK size and this legal burden. See the
proof harness under proof/; it is not the product APK.

## Standalone preview headless variant

The Android app has no use for JACK audio. Set
`ACCORD_HEADLESS_JACK_SHIM=1` when invoking `prepare.sh` and supply
`ACCORD_SHIM_CC_ARM64` and `ACCORD_SHIM_CC_X86_64` as needed. The independent
MIT-licensed, freestanding shim implements only the JACK C ABI imported by the
bundled QEMU and explicitly fails client creation. It is not JACK and does not
provide sound. The packaging script verifies each QEMU import, rebuilds the ELF
dependency graph, removes unneeded Berkeley DB and libsamplerate binaries, and
records the replacement's own hash, compiler and source. The resulting preview
contains 69 native files per ABI; the original graph has 71. The complete
corresponding-source archive may retain the original upstream source as a
documented superset; its final binary manifest describes what is actually
packaged. See `SOURCE-REBUILD.md` and the release's corresponding-source archive.

For a release APK, copy the generated manifest and notices into
`android/app/src/main/assets/third-party-licenses/` (manifest files in its
`manifest/` subdirectory). Build with both
`ACCORD_REQUIRE_EMBEDDED_LINUX=1 ACCORD_REQUIRE_HEADLESS_JACK_SHIM=1`.
The Python 3.11+ verifier checks every native file and firmware/data asset,
rejects any missing or extra files, and refuses the unmodified JACK/Berkeley DB
closure. This is not an assertion of legal review or compatibility certification.
