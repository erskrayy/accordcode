# Standalone Android QEMU experiment (NOT APPROVED FOR DISTRIBUTION)

This packages QEMU's native Android/Bionic executables and their actual ELF closure from
the upstream official Termux package repository, without installing the Termux app.
The output is intentionally private until all licenses/corresponding sources are
complete and device testing succeeds. It is **not** an attempt to execute downloaded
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

## Redistribution blocker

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
