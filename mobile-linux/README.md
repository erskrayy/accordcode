# Linux workspace on Android (experimental)

This is an **optional full Linux virtual machine** for AccordCode Work on Android. It does not emulate Linux through PRoot or turn off AccordCode's Bubblewrap sandbox. On ARM64 phones, the VM uses QEMU TCG and an official Debian 13 ARM64 cloud disk. The phone does not need root or broad storage access. It does need Termux (a supported upstream distribution) and roughly 1.5–2 GiB available RAM plus disk space for the Debian image, tools and projects; software-emulated compiling can be slow. A remote Linux backend is the lighter option.

The VM stores files in its own disk, in Termux-private storage. AccordCode's own sandbox restricts tools to the selected guest workspace. No phone directory is shared with QEMU, no ADB/root privileges are requested, no API or SSH port listens on external interfaces. The app reaches the existing authenticated API through an SSH loopback forward. A VM is an additional isolation boundary, not a security guarantee against every emulator vulnerability.

## 1. On the phone

Install a supported Termux build from its upstream [installation guide](https://github.com/termux/termux-app#installation). Open Termux:

```sh
pkg update
pkg install python git curl openssh qemu-system-aarch64-headless qemu-utils xorriso
git clone https://github.com/erskrayy/accordcode.git
cd accordcode/mobile-linux
python vm.py init
python vm.py start
```

Initialization downloads the official Debian cloud disk and its SHA-512 list over HTTPS, verifies the digest, generates a private per-VM SSH key, an independent SSH host key and a NoCloud configuration ISO. It refuses to overwrite a VM. The disk is grown sparsely to 12 GiB; actual disk usage depends on packages/projects. Your private files are not read. On first boot Debian installs required packages automatically. Check progress with `python vm.py status` and `python vm.py ssh` once SSH is available. If Debian package downloads fail, restore the phone’s Internet connection and run `python vm.py provision` to retry without wiping the guest. The default 1536 MiB VM may need more RAM for compilation; adjust via `--memory` (1024–4096) on start.

## 2. Install/update the agent inside Linux

After first boot, either transfer a trusted Linux ARM64 AccordCode CLI binary from your own build (fast), or build from the official locked repository inside the guest (slow):

```sh
python vm.py install-engine /path/to/accordcode-linux-aarch64
# OR, explicitly choose to compile in the guest:
python vm.py build-engine
```

Both paths validate the executable version and update only the guest binary. The build route verifies the Rust bootstrap checksum from the official Rust distribution, then builds the locked project. It does not fetch API keys. The tool runner remains disabled if the real Linux Bubblewrap namespace probe fails.

## 3. Connect Android

```sh
python vm.py serve
```

Choose a guest keyring passphrase when prompted (not your Android password; it is not saved in cleartext). Existing keys require the same passphrase. The process checks the real mount/user/network namespace sandbox, starts the guest's Secret Service, generates a fresh 256-bit API token and starts AccordCode bound to guest loopback, with an SSH tunnel to **http://127.0.0.1:8787** on the phone. Copy the displayed local token into AccordCode Android's connection settings. Keep this Termux session open while working, stop with Ctrl+C. Do not send the token to anyone. Provider keys are entered through AccordCode and stored in the guest's OS keyring.

By default the agent's shell cannot use the network; the provider connection itself can. Use `python vm.py serve --network` only if you intentionally want the agent's approved commands to use guest networking. The Android interface uses Confirm edits and an authenticated token; the engine sandbox remains mandatory. Each server is scoped to one guest workspace. Specify `--project my-project` before starting to create or reuse a guest directory under `~/Projects`.

To import a specific file into a selected project, use `python vm.py import-file SOURCE --project my-project`; no shared storage mount is created. To access the guest terminal, use `python vm.py ssh`. To shut it down, `python vm.py stop` (does not delete projects). Android may terminate background processes when memory is low; resume by starting the VM again. For phone-only use this is intentionally a separate Linux workspace, not automatic PC synchronization.

## Status/limits

This is a bootstrap/launcher, not a bundled Debian APK. The user must authorize and install Termux/QEMU and run the first initialization. The VM consumes CPU while running. QEMU/Android compatibility, boot time and thermal impact require testing on the actual device. The host-side tests verify the generated VM and SSH security configuration; they do not claim a phone hardware test.

### Verified development test

The launcher downloaded the real official Debian ARM64 disk (SHA-512 checked),
booted its Linux 6.12 aarch64 kernel in QEMU 10 TCG, authenticated over pinned
SSH, and installed the cross-built 0.1.5 ARM64 CLI. Actual Bubblewrap namespaces
could write inside the selected project but not see the guest's /etc/passwd.
The guest's real GNOME Secret Service unlocked successfully; its loopback API
returned 401 without a token. The disposable mock provider test
`test_guest.py` made a real agent request, waited for explicit approval, and
created the expected file in the project, not in the connection store. Explicit
file import also succeeded. No real provider credentials were used. The cloud
test environment required installing signed Debian packages transferred from
the host because its virtual guest could not reach the package mirrors; on a
phone, normal guest provisioning requires working Internet. The physical
Android device's QEMU performance and the Termux package setup still need
device testing.
