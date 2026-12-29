# Standalone Linux preview (Android 1.0.2-preview)

This app can boot a real Debian 13 ARM64 VM using QEMU TCG from an Android
application-private directory. It does not need root, Termux, broad filesystem
permissions, or the Termux RUN_COMMAND permission. Remote pairing and a distinct
optional manual Termux workflow remain available.

1. Tap **This phone → Install Linux**. Confirm the download once.
2. Debian and the engine are verified cryptographically against official
   published checksums over HTTPS. Where present, an immutable signed-APK
   engine asset and its SHA-256 replace the engine download. Debian installs
   required packages during first boot and therefore still needs Internet.
   Interrupted or failed package provisioning retries on the next VM launch.
3. The private VM disk grows up to 8 GiB. At least 2 GiB host free space is
   required for initial setup (Debian download, seed and temporary disk).
4. When the guest passes its authenticated health check, the launcher opens
   its workspace automatically. The foreground service has a stop action.
   A stop normally requests guest poweroff via an app-private QMP socket;
   forcibly terminating an unresponsive VM can risk uncommitted guest writes.
5. The saved guest disk is not overwritten on retries or subsequent launches.
   Removing a connection from the list does not remove its project files.
   Android uninstall / clearing app storage DOES remove the private VM disk.

The host executable and its dependencies must be built for Android/Bionic,
signed as APK native library entries in `app/src/main/jniLibs/{arm64-v8a,x86_64}/`,
and paired with firmware assets `app/src/main/assets/qemu-data/`. Without this
bundle the standalone path is explicitly unavailable; no fallback is presented
as a working standalone runtime. Android 8+ and the matching ABI are required.
First boot can take many minutes under CPU emulation. RAM allocation adapts to
device total memory. Guest Internet and performance are device-specific.

Host forwarding listens only on 127.0.0.1:8787; guest bridge accepts the NAT
interface and forwards to its own 127.0.0.1:8787. Guest API token is generated
per boot; the persistent keyring password is encrypted with Android Keystore.
Credentials are delivered solely through a private UNIX socket/virtio serial
channel, never in QEMU arguments or the NoCloud seed. The guest API itself
requires authentication, including on the local host port.

This is a preview: no guarantee of reliable boot on every Android phone,
guaranteed battery use, background process survival, guest upgrade/migration,
or production distribution until the bundled runner, actual guest VM, APK
signing/upgrades and QEMU dependency licence/source obligations are verified.

Build with official SDK and JDK as described in `build.sh`. Run deterministic
host tests with `android/tests/host.sh`; a seed fixture can be generated with
`RuntimeTest seed` using all exact NoCloud root filenames.

The packaged libslirp resolver is relocated to the VM's private working
directory. At each explicit VM launch Android writes the active network's
advertised DNS server addresses to that private file; it never substitutes
a random public resolver. Guest DNS operates through QEMU NAT and does not
promise Android's Private DNS transport semantics. A physical-device
network test is still needed. No broad storage permission is requested.

Standalone preview release builds also require the verified headless native
payload (see [native packaging](native-qemu/README.md)). The optional JACK
backend fails initialization intentionally; the guest has no audio device.
A complete ARM64 Debian fixture test at 768 MiB verified automatic bootstrap,
administrator API authentication, creation of a native model connection, a
real approved workspace file write, and preservation of that file and the
Secret Service provider credential across a full VM shutdown and reboot.
A forced package-index failure was separately verified to recover on the next
boot without deleting the project. These are actual guest integration tests,
not a claim of successful download or first run on a physical Android device.
