# AccordCode Android embedded QEMU corresponding-source and notices
Scope: QEMU 11.1.4 and its Android/Bionic ELF dependency closure and supplied
ARM64 firmware, from official signed Termux packages. This is not the app source
itself; publish the matching AccordCode application source at the same release.
Never include private signing keys, provider credentials or test guest SSH keys.

## Source provenance
The original package versions and binary SHA-256 hashes are recorded per ABI
in binary-manifest/*.json. The exact SHA256-signed package indices and InRelease
are included. The public official Termux autobuilds key fingerprint is
CC72CF8BA7DBFA0182877D045A897D96E57CF20C (spaces immaterial).
The exact recipe snapshot is c58a5738a11278f57d55631f2f4376562a598733 dated
2026-12-29T13:46:08Z, before the 13:47:36 UTC index signature.
See corresponding-source/source-lock.json and source-results.json for upstream
archive SHA-256s, official URLs, alternate exact mirrors, and compound sources.
All simple copyleft recipe source archives have been verified against their
pinned expected hashes. PulseAudio is a git source recipe; exact v17.0 commit
1f020889c9aa44ea0f63d7222e8c2b62c3f45f68 was cloned recursively and archived
without git metadata. The additional libandroid-support and nettle sources are
also SHA-256 verified. Termux's ncurses recipe additionally generates unrelated
standalone terminfo files from rxvt-unicode, kitty, alacritty and foot at install
time; we do not bundle those data files or programs. The exact ncurses base
commit archive is provided. Cyrus SASL is permissively licensed; the official
gzip and Slackware xz source archives decompress to the exact same tar SHA256
8af6c823362228fc9b874a499698ae736ca389b06f109570f8d0780596e8b7fb. The recipe
Fossies xz compression must not be confused with this independently confirmed
source tree. See the source lock for exact-compression verification status.

The verified QEMU tarball includes the actual iPXE and EDK2 ROM source trees.
The supplied efi-virtio.rom and pxe-virtio.rom byte-for-byte match pc-bios files;
the two EDK2 firmware .fd files match the decompressed pc-bios .fd.bz2 files.

The Termux libc++ runtime is a prebuilt NDK permissively licensed component.
We verified official NDK r30 (revision 30.0.16248370) archive SHA256
753611f410d002cfcd3f3dc2ef49aad532089d3180b436c060a90bf0fcb64df2 and matched
original libc++_shared.so ELF build IDs for both architectures. NDK source
revision and complete Android LLVM patch mapping from its own
clang_source_info.md and AndroidVersion.txt are included in corresponding-source.
Official NDK: https://dl.google.com/android/repository/android-ndk-r30-linux.zip
The Android NDK build tool archive itself is not included here; it can be
obtained using the verified hash above. See licenses/NDK-r30-NOTICE and
NDK-r30-sysroot-NOTICE.

## Original binary relocation
Extract this archive into a writable directory. Copy binary-manifest/InRelease,
aarch64.gz and x86_64.gz into a new CACHE directory and invoke:

    ./packaging/prepare.sh CACHE OUTPUT "$(command -v patchelf)"

The script refuses a missing/invalid signature or any wrong package SHA-256.
It downloads exactly the .deb filenames in the supplied signed snapshot, without
executing package scripts, and extracts them below CACHE/{aarch64,x86_64}/unpack.
Because Termux is rolling-release, mirrors may no longer host old .deb files:
do not substitute newer packages silently. Rebuild exact recipe versions from
source if needed. The resulting OUTPUT/lib contains only the actual ELF closure,
with SONAME/DT_NEEDED adjusted for APK native-library naming and RPATH removed.
The modified libslirp has one exact embedded NUL-terminated resolver config path
replaced with ./resolv.conf (NUL-padded without changing layout). All other
original library code is preserved. Patchelf 0.19.3.0 was used; verify tool version.
The controller writes device-resolver addresses to an app-private resolv.conf.
The APK installs host executables under nativeLibraryDir; no writable downloaded
host executable or interpreter is ever needed.

## Rebuilding or relinking modified components
Use the exact recipe snapshot archive in corresponding-source. It contains the
Termux build system, package recipes, header/source fragments, Android patches,
build scripts and the official Docker wrapper. Follow its own README and
https://github.com/termux/termux-packages/wiki/Build-environment to set up the
supported build environment. Use the verified Android NDK r30 release above
and the exact source archives rather than automatically selecting current versions.
For example, unpack the recipe snapshot, enter its official Docker build
environment, and build with:

    ./build-package.sh -a aarch64 qemu-system-x86-64-headless
    ./build-package.sh -a x86_64 qemu-system-x86-64-headless

The recipe produces qemu-system-aarch64-headless, qemu-utils, qemu-common and other
subpackage .debs. Build an individual modified LGPL/GPL component via the
corresponding package directory listed in source-lock.json, using the same
architecture and dependency versions (the signed binary manifest lists all).
The source-lock filenames differ from original URLs to avoid collisions; copy
verified files into the official build cache using the URL's original basename,
or serve that verified cache as a local source mirror. Record any source changes
and archive hashes. The recipes are pinned, but we have not performed a complete
source rebuild of every native package to verify reproducibility.

For a user's custom modified build, extract the user's rebuilt .deb into a
separate copy of the corresponding verified original unpack tree (never overwrite
the shipped package metadata; annotate any new package version/hash). Then run
packaging/relocate.py with that tree and the correct ABI. It discovers the new ELF
closure and refuses missing libraries, copies the native libraries and runs the
documented transformations. Android application source must be obtained at the
matching release, and the OUTPUT/lib/{arm64-v8a,x86_64} directories copied into
android/app/src/main/jniLibs, OUTPUT/assets/qemu-data into android/app/src/main/assets.
The embedded guest engine must be built from the matching AccordCode Rust source
as described in that project's Android README. Use Android SDK 35, build-tools
35.0.0, JDK and android/build.sh to compile/sign the APK using your *own* key.
Do not require the original author's private APK signing key. You can install
the modified signed APK on an Android device you control (back up existing
projects; Android may require removing a differently signed same-package APK).
The source and transformation scripts enable replacing shared libraries, relinking
the app package and installing a modified version while preserving Android W^X.

## Verification boundaries
On AOSP Android API35 x86_64 ordinary UID 10148, target SDK 34, both APK-installed
native QEMU programs executed, were executable but not writable, qemu-img created
a 64MiB qcow2, and guest ARM64 TCG executed a bare-metal UART test with
split-wx=on. Full Linux image download in the isolated cloud AOSP emulator was
blocked by DNS UnknownHostException. Real physical ARM64 phone and complete
remote network first-run remain unverified. Do not treat source packaging alone
as proof of those runtime paths or as a legal review of all upstream combined
license compatibility.

## Headless preview variant: explicit JACK unavailability shim
The recommended headless preview replaces the original libjack binary with the
independent, MIT-licensed, freestanding implementation in packaging/headless/.
It is a source-built ABI adapter, **not an audio implementation**: opening any
JACK client always returns NULL with JackFailure | JackServerFailed (0x11);
client operations fail or return empty values. Do not use this variant for audio.
QEMU's headless guest needs no JACK. The actual QEMU ELF import set has 21 JACK
symbols and the shim exports precisely those symbols, with zero DT_NEEDED,
zero unresolved runtime symbols, no GLIBC symbol versions, and 16 KiB LOAD
alignment. Original QEMU and qemu-img binaries are unchanged. The original
QEMU → JACK → Oracle Berkeley DB (AGPL-3.0) dynamic dependency and unused
libsamplerate are gone from the final APK ELF closure. This is independently
written source rather than a license exception, stripped dependency list, or
concealed substitute. The binary manifest records every replaced/pruned file.
The full upstream source archive is retained as a superset including original
JACK/DB sources, but those original binaries are not part of this variant.

To reproduce this explicit variant, set these environment variables:

    export ACCORD_HEADLESS_JACK_SHIM=1
    export ACCORD_SHIM_CC_ARM64=aarch64-linux-gnu-gcc
    export ACCORD_SHIM_CC_X86_64=gcc
    ./packaging/prepare.sh CACHE OUTPUT /usr/bin/patchelf

The shim is freestanding: a standard cross GCC and host GCC are used only to
emit ELF machine code with a compatible C ABI and no dynamic libc dependency;
it is not a host Linux executable. The script uses -nostdlib, -fPIC,
-fno-stack-protector, -Wl,--no-undefined, SONAME libjack.so.0.so and 16 KiB
maximum/common page size, then verifies imports/exports and dependencies via
readelf. Independently replacing JACK with a full implementation would require
new dependency/notice/source verification. A proper minimal from-source QEMU
build without audio/GUI/SPICE extras remains preferable long term.
