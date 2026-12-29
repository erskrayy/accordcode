# AccordCode Desktop: private AUR staging

The package is **accordcode-desktop 0.1.5-1** (x86_64). Android has a
separate version, 1.0.0; the official source tarball at release tag
`1.0.0` contains desktop/CLI engine 0.1.5. The recipe fixes the source
URL, SHA-256 and Git revision. It is not a moving `-git` package and does
not download a prebuilt desktop binary.

## Before publication

1. **No public submission has been performed.** Upstream's current LICENSE
   says all rights reserved and expressly grants no distribution or publishing
   rights. The copyright owner must decide/authorize the distribution and
   packaging terms before uploading an AUR recipe or redistributing compiled
   binaries. A public source URL is not itself a license. Keep the custom
   license identifier and install the license file, or update metadata only
   after the owner explicitly chooses a license.
2. Verify the published source URL returns the exact digest in PKGBUILD
   (`makepkg --verifysource`). Do not regenerate or skip the checksum merely
   because a download fails. The filename is pinned to the release asset
   `AccordCode-1.0.0-source.tar.gz`.
3. In a clean x86_64 Arch environment as an ordinary user, with an unlocked
   Secret Service (GNOME Keyring, KeePassXC configured for Secret Service,
   KWallet, etc.), run:

   ```sh
   sudo pacman -S --needed base-devel devtools namcap
   makepkg --verifysource
   makepkg --printsrcinfo > .SRCINFO
   makepkg -s --needed
   namcap PKGBUILD accordcode-desktop-0.1.5-1-x86_64.pkg.tar.zst
   # Install only after reviewing the package:
   sudo pacman -U ./accordcode-desktop-0.1.5-1-x86_64.pkg.tar.zst
   /usr/bin/accordcode --version
   /usr/bin/accordcode-desktop --version
   /usr/bin/accordcode-desktop
   ```

   Check both CLI and desktop share the same version, tray icon, project
   selection, settings, command permissions, and actual local Secret Service.
   For a proper clean chroot build, use Arch devtools (`extra-x86_64-build`)
   after the source and dependency checks succeed. Do not publish a package
   built on another Linux distribution as an Arch binary.

4. Only the AUR recipe files belong in an AUR Git repository:
   `PKGBUILD`, `.SRCINFO`, `aur-update.patch`, and any owner-approved license
   for the recipe itself. Do not commit the upstream tarball, compiled
   package, private key, build cache or user's connections/sessions.
   For future tags, update the source tag, source digest, engine `pkgver`
   (and reset `pkgrel`), commit revision and regenerate `.SRCINFO`. Remove
   the overlay once the upstream published release includes these fixes.

Reference: [Arch Rust packaging guidelines](https://wiki.archlinux.org/title/Rust_package_guidelines),
[AUR submission guidelines](https://wiki.archlinux.org/title/AUR_submission_guidelines),
[.SRCINFO](https://wiki.archlinux.org/title/.SRCINFO).

## Package vs curl installation

Use **one** installation method. The package installs files under
`/usr/lib/accordcode`, `/usr/bin`, and `/usr/share`, never under HOME.
The per-user curl installation uses `~/.local/bin`,
`${XDG_DATA_HOME:-$HOME/.local/share}/accordcode-app`, and a user desktop
entry. Both share existing user configuration, connections, and sessions
under the normal AccordCode data paths; neither should remove them.

Before switching from curl to pacman, close the desktop and inspect:

```sh
type -a accordcode accordcode-desktop
ls -l ~/.local/bin/accordcode ~/.local/bin/accordcode-desktop
ls -l "${XDG_DATA_HOME:-$HOME/.local/share}/applications/accordcode.desktop"
```

If these are the old source-install launchers, move **only those verified
launchers and that desktop entry** to a backup directory (not the application
data/generations). Do not blindly delete unrelated files with these names.
After installing the package, run `hash -r` and verify
`command -v accordcode-desktop` is `/usr/bin/accordcode-desktop`. The
system desktop entry uses an absolute executable path. A stale user desktop
entry with the same filename may override the system menu entry; back it up
only after verifying it belongs to the old source installation.

The package has a pacman install-method marker: its update dialog advises
using an AUR helper or fresh `makepkg -si`, never the curl installer.
A newer upstream source version does not guarantee that an AUR update has
already been published. The next upstream curl installer likewise detects
the pacman marker and refuses a parallel source installation by default
(`ACCORDCODE_ALLOW_PARALLEL_INSTALL=1` permits intentional coexistence).
If reverting to curl, first remove just the system package through pacman,
not user's data, then follow the normal source installer.

## Tests

`python3 tests/platform/test_aur_recipe.py` (repository root) validates
recipe syntax, source/checksum metadata, and overlay digest. To additionally
verify a downloaded/local release archive against the exact recipe and
dry-run the patch:

```sh
python3 tests/platform/test_aur_recipe.py --source-archive /path/to/AccordCode-1.0.0-source.tar.gz
```

An actual makepkg-built artifact from a non-Arch host is suitable only
for examining the recipe/contents, not for distribution or installing on
an Arch machine. Native Arch dependency resolution, ABI compatibility,
namcap and graphical launch on Arch still require the clean-Arch check.

### Recorded development verification (2026-12-29)

- Official release API reported the source asset digest matching the recipe;
  real makepkg 7.0 downloaded it afresh using `--verifysource`, and both
  SHA-256 source checks passed.
- Real `makepkg --printsrcinfo` generated the metadata. Real
  `makepkg --source` produced a source-only archive containing exactly the
  PKGBUILD, .SRCINFO and overlay (no application source/binary/cache).
- Real non-root makepkg/fakeroot built and packaged x86_64 engine 0.1.5 on
  a disposable Debian 13 host with Rust 1.99.1, cached/frozen cargo sources
  and extracted compatible GTK 3/WebKitGTK 4.1 dependencies. Dependency
  checks were explicitly skipped because this is not Arch. Build, check
  and package completed. After prefix remapping, no source-directory
  reference warning remained; the package binary was checked for the
  actual temporary source path and none remained.
- Extracted packaged CLI and desktop launchers both report engine 0.1.5,
  with the desktop reporting exact source commit
  `0172ce21591fec17c9f05949bb56173b1500cb86`. Desktop entry validation,
  PNG tray icon and version/revision/install-method files verified.
- 3 recipe tests (including exact real makepkg .SRCINFO output), 4 update
  tests, and both CLI/desktop source-installer upgrade/rollback fixture
  tests passed. The installer fixture's user settings were unchanged.
- The full dependency build did not use real API keys, launch a model,
  install on the owner's machine, or publish to AUR. Clean Arch dependency
  resolution and actual desktop launch on Arch remain unverified.
  Versioned source/patch digests and frozen Cargo dependencies aid
  reproducibility; bit-identical builds across different host toolchains
  are not claimed. Set a fixed SOURCE_DATE_EPOCH in a matched clean Arch
  chroot when comparing builds.
