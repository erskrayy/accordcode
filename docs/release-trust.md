# AccordCode release signing and recovery

This branch is based on QA 10020, commit `335f8bc08c6c0bba44ddbf0fa22b5d5be0b4a3b2`. Version 0.0.1 stays unchanged. Build 10023 is the first intended signed distribution candidate; 10021 remains the minimum accepted format-compatible signed build. The existing v0.0.1 historical tag and legacy assets are preserved. Signed assets use independent v2 names to avoid breaking existing unsigned clients during migration. Decide the next unused build number against the owner's release ledger before signing. Keep `Cargo.toml` and the minimum accepted build in `desktop/release_client.py` consistent. Use a strictly increasing build and a nondecreasing stable version. Never reuse a build for different bytes.

## Establish owner trust

Android release publication is paused; the Android signing commands below are retained solely as historical reference. Linux release signing and updates are unchanged.

Run commands in Bash from the repository root in an isolated trusted checkout. Use a private, backed-up offline key directory outside the checkout, build output and CI. The distribution key is independent of every APK signing keystore. Clients use RSA-3072 with SHA-256 and PKCS#1 v1.5 via OpenSSL or Java's Signature API. The 384-byte detached signature covers the exact manifest bytes, including the final LF. There is no runtime public-key override.

If an owner-managed distribution key exists, use its exported RSA-3072 public key. Only for a new identity, the owner can initialize an encrypted distribution key on the offline machine as follows. The command refuses to overwrite an existing file.

```bash
set -eu
umask 077
vault="$HOME/.local/accordcode-owner"
mkdir -p "$vault"
key="$vault/distribution.pem"
test ! -e "$key" && test ! -L "$key" || exit 1
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -aes-256-cbc -out "$key"
openssl pkey -in "$key" -pubout -out "$vault/distribution.pub"
openssl pkey -pubin -in "$vault/distribution.pub" -outform DER | openssl dgst -sha256
```

OpenSSL prompts on a terminal. Never paste passwords or private material into command arguments, code, chats or CI. Transfer only the public file to the build checkout. Check its SPKI SHA-256 through an independent authenticated channel. Set `pub` to that public file. After reviewing the chosen build in Cargo.toml, run the following commands.

```bash
python3 -IB scripts/release.py pin "$pub"
git diff -- Cargo.toml scripts/install.sh desktop/release_client.py android/app/src/main/java/su/accordcode/work/Updates.java
git add Cargo.toml scripts/install.sh desktop/release_client.py android/app/src/main/java/su/accordcode/work/Updates.java
git commit -m "Pin reviewed AccordCode distribution public keys"
git rev-parse HEAD
```

Pin accepts one to four public PEMs, printing their fingerprints. It updates the Python verifier embedded in the Rust CLI, the shell wrapper's client hash and Android's public pins. Rebuild every client. Rotate by shipping a transition client containing both keys, signed by the currently trusted key. After adoption, release a new-key-only client. A compromised old root needs independently authenticated re-bootstrap. In an unprovisioned checkout, source development works and every distribution path refuses signed and unsigned candidates alike.

## Build and compare

Use a clean Linux host with trusted Git, GNU tar, Rust and Cargo 1.99.1, a C compiler, CMake, Python 3.11+ and OpenSSL 3. The release workflow pins the Rust version and action commits. Cargo.lock fixes crate versions and checksums. Cache dependencies once from a trusted source, disconnect network access, and use the same system image, compiler, linker and Python/zlib versions for both builds. A moving Ubuntu runner label alone does not pin the operating system.

```bash
cargo fetch --locked
cargo fmt --all -- --check
cargo clippy --workspace --locked --offline --all-targets -- -D warnings
cargo test --workspace --locked --offline
bash scripts/package-linux.sh dist/first
bash scripts/package-linux.sh dist/second
diff -qr dist/first dist/second
(cd dist/first && sha256sum -c SHA256SUMS-v2 && sha256sum candidate.json)
```

Use new, empty output directories. The build uses tracked files at HEAD, frozen Cargo, the commit epoch, deterministic USTAR and gzip headers, fixed modes and compiler path remapping. The unsigned candidate includes the matched archive, standalone engine, pinned verifier, CycloneDX 1.5 inventory of the entire Cargo lock (including build, optional and test dependencies), in-toto statement using the SLSA provenance v1 predicate, checksums and candidate.json. Provenance is a builder statement covered by the signed file digests. It makes no claim of independent builder attestation or SLSA certification. Host GTK, Python, the Android guest and system libraries fall outside the Cargo inventory.

For CLI-only builds use `ACCORDCODE_RELEASE_TARGETS=x86_64-unknown-linux-gnu bash scripts/build-release.sh dist/cli`. Supply whitespace-separated target triples with the corresponding toolchains installed. Cross-target binaries need their own target-host acceptance run. The old unsigned manifest and arbitrary binary injection modes cannot produce a release. The v2 client resolves exact filenames beside a signed manifest. No remote URL from manifest data is followed.

## Offline owner signature

Independently review the commit and compare both outputs, including the standalone binary, before approving the SHA-256 of candidate.json. Record the approved digest separately. Move the candidate and a trusted clean checkout of that exact commit to the offline signer. Never run candidate executables there. Set `approved` to the independently reviewed 64 lowercase hex characters, `dist` to the transferred candidate directory, `key` to the existing protected private PEM and `pub` to its public PEM.

```bash
python3 -IB scripts/release.py sign "$dist" --approve "$approved" --key "$key" --days 14
openssl dgst -sha256 -verify "$pub" -signature "$dist/linux-install-manifest-v2.json.sig" "$dist/linux-install-manifest-v2.json"
(cd "$dist" && sha256sum -c SHA256SUMS-v2)
```

The signer checks the checkout, signed subject list, file sizes and digests, lock inventory, source files inside the bundle and its matched CLI. It verifies its own signature against the compiled pins before writing any signed metadata. For reproducible signature bytes pass the same recorded `--issued UNIX_SECONDS` within the freshness window. Maximum lifetime is 31 days. Re-sign identical bytes before expiry. A changed artifact needs a new build.

Keep all files listed in the signed manifest together with `linux-install-manifest-v2.json`, `manifest-v2.json`, `manifest-0.0.1-v2.json` and their individual `.sig` files. CLI-only builds omit the Linux archive manifest. Keep candidate.json with the internal review records. CI only uploads unsigned candidates to workflow artifacts. Signing, release publication and tag management are separate owner actions. These tools perform no publishing.

## Install, upgrade and recovery

Use a trusted copy of this exact pinned checkout or the full one-command bootstrap printed by the signer, delivered over an independently authenticated channel. The bootstrap first verifies a fixed SHA-256 of the entire downloaded verifier. It runs from Bash and Fish. A mutable remote shell script piped directly to Bash can replace its own trust keys. It is unsuitable as a trust root. A new helper digest requires an updated bootstrap command. A trusted installed verifier can continue to check later releases using its pinned keys.

```bash
bash scripts/install.sh
bash scripts/install.sh --bundle "$dist/AccordCode-0.0.1-linux-x86_64-signed.tar.gz"
python3 -I -B "$HOME/.local/share/accordcode-app/current/desktop/release_client.py"
```

These are alternative entry points. Supply the original archive and adjacent signed metadata for offline use. The trusted installer verifies before extraction. It never invokes an archive's shell scripts and rejects an unexpected bundled entry point. Do not execute install.sh from a downloaded archive before independent signature verification. Use `--cli-only` for a matched installation without a desktop, `--dir` and `--app-dir` to keep custom roots, and `--version 0.0.1` to constrain the version. For nondefault desktop entry directories use `--menu-dir`. Managed installations retain exact launcher locations in a local layout receipt; the desktop update command preserves them rather than creating duplicate copies. Legacy custom installs without a verifiable layout require their original paths to be supplied explicitly. Keep XDG paths and these options consistent across runs. Pacman installations should update with their package manager. Close the desktop and tray before reopening. The updater does not stop running processes.

For a separate standalone CLI use `bash scripts/install.sh --manifest "$dist/manifest-v2.json" --dir "$HOME/standalone-bin"`. A provisioned CLI supports `accordcode update --check --json` and `accordcode update --apply`, with optional `--manifest URL_OR_PATH`. This requires Python 3.11+ and OpenSSL 3. Remote mirrors use HTTPS. Loopback HTTP is allowed for controlled tests. Legacy unsigned clients must migrate using the new authenticated bootstrap. Do not rely on an old client to enforce signatures.

The signed archive has an exact member list and expansion bounds. The installed version, build, revision and received hash must agree. Release numbers below the stored floor, version downgrades, expired releases, changed bytes for an accepted build and foreign targets are refused. A new machine has only the embedded floor and clock until it has installed a signed release. Keep a trustworthy clock. Local administrators, a compromised signing key, same-user code that can overwrite the verifier, deleted state and withholding a still-valid newer release are outside this protection.

Rerun the same command after a failed transfer or interruption. Range resumes use a private file named by digest. A server that ignores Range triggers a full restart. A directory lock releases on exit or crash. Before switching, the installer saves old launchers and a transaction record. Recovery restores them if the `current` switch did not commit, or finishes the high-water record if it did. Old generations remain under `releases` and launcher copies under `backups`. Standalone installs keep the last binary in `.accordcode.release/previous` and commit by atomic rename. A crash between writing the standalone floor and rename requires retrying that build or a newer one. For a functional regression after a successful update, sign a corrected higher build. Never lower or delete the floor to force an older network release. No process writes application credentials or sessions.

`--source PATH` builds an explicitly trusted, clean local Git checkout. This is a separate development trust decision. Use separate application, launcher and desktop-entry roots for experimental builds; source installs cannot replace a signed installation. Local build receipts prevent a signed update from accidentally downgrading a newer local build. `--ref` checks the remote commit against the signed revision before building. The historical Windows installer is outside the Linux/Android channel and is incompatible with v2. Do not use it to authenticate releases.

## Android continuity

The tracked stable manifest uses `su.accordcode.agent`, versionName 0.0.1, versionCode 10010. The supplied QA notes document a distinct `su.accordcode.agent.harnessqa`, versionName 0.0.1-qa, versionCode 10020, certificate SHA-256 `0dbb9850face49509a17641db9c254348e364329867e9d540f70a46030e23f78`. That fingerprint applies only to harness QA. The stable owner certificate has not been supplied. Preserve the existing package and signer for each track. Compare the prior verified APK from that track against the owner's independent certificate record. Increase the Android versionCode above the latest installed code on that track in a reviewed commit. Never derive the stable certificate from the new candidate alone.

Use JDK 21, API 35 and Android build-tools 35.0.0. Stage the existing verified guest and native payloads per android/EMBEDDED-LINUX.md. The source archive excludes those binaries. Set `ANDROID_SDK_ROOT`, `previous` (absolute previous APK path), `cert` (approved lowercase SHA-256), `keystore` (existing absolute APK keystore path), `alias_name` (existing alias) and `key` (separate distribution PEM). Use a clean build directory. Use interactive password prompts.

```bash
tools="$ANDROID_SDK_ROOT/build-tools/35.0.0"
"$tools/apksigner" verify --verbose --print-certs "$previous"
export ACCORD_ANDROID_RELEASE=1
export ACCORD_ANDROID_PREVIOUS_APK="$previous" ACCORD_ANDROID_CERT_SHA256="$cert"
export ACCORD_ANDROID_SIGNING_KEYSTORE="$keystore" ACCORD_ANDROID_SIGNING_ALIAS="$alias_name"
unset ACCORD_ANDROID_SIGNING_PASS_FILE
ACCORD_REQUIRE_EMBEDDED_LINUX=1 ACCORD_REQUIRE_HEADLESS_JACK_SHIM=1 bash android/build.sh
python3 -IB android/continuity.py --tools "$tools" --previous "$previous" --certificate-sha256 "$cert" android/build/AccordCode.apk
mkdir -p dist/android
apk="$PWD/dist/android/AccordCode-Android-0.0.1.apk"
cp -n android/build/AccordCode.apk "$apk"
sha256sum "$apk"
```

After reviewing the APK, set `apk_digest` to its independently approved SHA-256. Use the intended existing release label as a string. The following example changes no tag.

```bash
python3 -IB scripts/sign-android.py --apk "$apk" --previous "$previous" --tools "$tools" \
  --certificate-sha256 "$cert" --tag v0.0.1 --approve "$apk_digest" --key "$key"
openssl dgst -sha256 -verify "$pub" -signature "$apk.manifest.sig" "$apk.manifest"
```

The stable signer checks both APK signatures, package, code progression, version, native ABIs, guest payloads, permissions and alignment. Keep the APK, its `.manifest` and `.manifest.sig` together. The signed statement has 12 ASCII lines with final LF, covering the format, package, certificate, tag, asset, versionCode, size, APK SHA-256, Git revision, distribution build, issue and expiry seconds. The Android app checks the metadata signature, exact GitHub repository, API asset size and digest, installed signer and versionCode before offering a release page. It never downloads or installs an APK automatically. Browser-downloaded bytes require separate verification. Android checks the package signature during installation. A QA install receives no stable offer. A device update test with the owner's actual APK is still necessary.

## Repeat the acceptance tests

On a disposable Linux host with Fish, the GTK dependencies in desktop/README.md and the locked Cargo cache, run these as an unprivileged user. The fixture tests generate short-lived keys under private temporary directories. The two real CLI commands below use the trusted candidate with owner pins already provisioned. Use a disposable HOME and test keys for local rehearsals.

```bash
cargo build --frozen -p accordcode
for suite in test_install_desktop test_remote_installer test_package_linux test_update test_desktop_update test_device_scope; do
    python3 "tests/platform/$suite.py" -v
done
bash tests/platform/test_linux_bundle.sh "$dist/AccordCode-0.0.1-linux-x86_64-signed.tar.gz"
"$dist/accordcode-0.0.1-x86_64-unknown-linux-gnu" update --check --manifest "$dist/manifest-v2.json" --json
```

For the Android tests use the same SDK and JDK, and set JSON_JAR to an absolute path to the org.json 20250517 jar. The SDK test builds temporary development APKs and leaves the owner's APK and keystore alone.

```bash
bash android/tests/host.sh
bash android/tests/signed-updates.sh
bash android/tests/continuity.sh
```

For a full rehearsal, use a throwaway clone and test distribution key, pin only the test public key, and commit inside that disposable clone. Run the build, comparison, signature and acceptance commands there. Discard the clone, test keys and all test-signed binaries afterward. Never ship this fixture client.

### Installer client digest pins
The checkout/bundle wrapper's `client_sha` authenticates the adjacent client
and must match the source being packaged. The piped raw-main bootstrap instead
uses `remote_client_sha`, which must match the client already published in
the latest signed release. Keep this latter pin unchanged for source-only
updates; advance it only after publishing and verifying the corresponding
signed release. Both paths still verify the selected digest before execution.
