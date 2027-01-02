#!/usr/bin/env bash
# Minimal dependency-free native Android build using the official installed Android SDK.
set -euo pipefail
cd "$(dirname -- "$0")"
# Pause all signed APK release builds until Android development resumes.
if [[ "${ACCORD_ANDROID_RELEASE:-0}" == 1 ]]; then
  echo "Android releases are paused. No release APK will be built." >&2
  exit 1
fi
sdk="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}}"
api="${ANDROID_PLATFORM:-35}"
tools="$sdk/build-tools/${ANDROID_BUILD_TOOLS:-35.0.0}"
platform="$sdk/platforms/android-$api/android.jar"
for tool in aapt2 d8 zipalign apksigner; do
  [ -x "$tools/$tool" ] || { echo "Install Android build-tools 35.0.0: $tools/$tool" >&2; exit 1; }
done
[ -f "$platform" ] || { echo "Install Android platform $api: $platform" >&2; exit 1; }
command -v javac >/dev/null
command -v keytool >/dev/null
command -v jar >/dev/null
if [[ "${ACCORD_ANDROID_RELEASE:-0}" == 1 ]]; then
  : "${ACCORD_ANDROID_SIGNING_KEYSTORE:?Owner keystore required}"
  : "${ACCORD_ANDROID_SIGNING_ALIAS:?Existing signing alias required}"
  : "${ACCORD_ANDROID_PREVIOUS_APK:?Previous verified APK required}"
  : "${ACCORD_ANDROID_CERT_SHA256:?Pinned signing certificate required}"
fi
build="$PWD/build"
mkdir -p "$build"
tmp="$(mktemp -d "$build/.compile.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp/gen" "$tmp/classes" "$tmp/dex"
if [ "${ACCORD_REQUIRE_EMBEDDED_LINUX:-0}" = "1" ]; then
  [ -s app/src/main/assets/embedded-guest/runtime-manifest.json ] || { echo "Pinned Debian runtime manifest missing" >&2; exit 1; }
  [ -s app/src/main/assets/qemu-data/edk2-aarch64-code.fd ] || { echo "Embedded QEMU firmware missing" >&2; exit 1; }
  [ -s app/src/main/assets/embedded-guest/accordcode-linux-aarch64 ] && [ -s app/src/main/assets/embedded-guest/engine.sha256 ] || { echo "Embedded engine asset missing" >&2; exit 1; }
  (cd app/src/main/assets/embedded-guest && sha256sum -c engine.sha256)
  # Verify canonical source and immutable manager asset pins, no CLI install.
  for script in harness.py harness_pty.py; do
    cmp "../mobile-linux/$script" "app/src/main/assets/embedded-guest/$script"
  done
  (cd app/src/main/assets/embedded-guest && sha256sum harness.py harness_pty.py | cmp - harness.sha256)
  verify_args=()
  if [ "${ACCORD_REQUIRE_HEADLESS_JACK_SHIM:-0}" = "1" ]; then verify_args+=(--headless-jack-shim); fi
  python3 native-qemu/verify-payload.py app/src/main "${verify_args[@]}"
  for abi in arm64-v8a x86_64; do
    [ -s "app/src/main/jniLibs/$abi/libaccordqemu.so" ] && [ -s "app/src/main/jniLibs/$abi/libaccordqemuimg.so" ] || { echo "Embedded QEMU missing for $abi" >&2; exit 1; }
  done
fi
"$tools/aapt2" compile --dir app/src/main/res -o "$tmp/resources.zip"
asset_flags=()
if [ -f app/src/main/assets/embedded-guest/fast-image.qcow2 ]; then
  # QCOW2 clusters and .deb files already contain compression. Store the
  # prepared assets without an additional APK decompression pass.
  asset_flags+=(-0 qcow2 -0 tar)
fi
"$tools/aapt2" link --manifest app/src/main/AndroidManifest.xml -I "$platform" \
  --custom-package su.accordcode.work --java "$tmp/gen" -A app/src/main/assets "${asset_flags[@]}" -o "$tmp/resources.apk" "$tmp/resources.zip"
mapfile -d '' sources < <(find app/src/main/java "$tmp/gen" -name '*.java' -print0)
javac -encoding UTF-8 --release 8 -classpath "$platform" -d "$tmp/classes" "${sources[@]}"
jar cf "$tmp/classes.jar" -C "$tmp/classes" .
"$tools/d8" --min-api 26 --lib "$platform" --output "$tmp/dex" "$tmp/classes.jar"
(cd "$tmp/dex" && jar uf "$tmp/resources.apk" classes*.dex)
# Host binaries and shared libraries are immutable signed APK entries, extracted by PackageManager.
if [ -d app/src/main/jniLibs ]; then
  mkdir -p "$tmp/native/lib"
  cp -R app/src/main/jniLibs/. "$tmp/native/lib/"
  (cd "$tmp/native" && jar uf "$tmp/resources.apk" lib)
fi
if [ -d app/src/main/jniLibs ]; then
  "$tools/zipalign" -f -P 16 4 "$tmp/resources.apk" "$tmp/aligned.apk"
else
  "$tools/zipalign" -f -p 4 "$tmp/resources.apk" "$tmp/aligned.apk"
fi
# A generated development key is not a production signing key. Retain it to update local test installs.
if [ -n "${ACCORD_ANDROID_SIGNING_KEYSTORE:-}" ]; then
  [ -f "$ACCORD_ANDROID_SIGNING_KEYSTORE" ] || { echo "Signing keystore missing" >&2; exit 1; }
  # apksigner prompts securely when needed; no password in args, logs or source.
  if [ -n "${ACCORD_ANDROID_SIGNING_PASS_FILE:-}" ]; then
    [ -s "$ACCORD_ANDROID_SIGNING_PASS_FILE" ] && [ -n "${ACCORD_ANDROID_SIGNING_ALIAS:-}" ] || { echo "Signing pass file or alias missing" >&2; exit 1; }
    # The signer reads both streams independently. Never expose the passphrase
    # to process arguments, logs, or the source archive.
    (umask 077; cp -- "$ACCORD_ANDROID_SIGNING_PASS_FILE" "$tmp/key-password")
    "$tools/apksigner" sign --ks "$ACCORD_ANDROID_SIGNING_KEYSTORE" --ks-key-alias "$ACCORD_ANDROID_SIGNING_ALIAS" \
      --ks-pass "file:$ACCORD_ANDROID_SIGNING_PASS_FILE" --key-pass "file:$tmp/key-password" --out "$tmp/signed.apk" "$tmp/aligned.apk"
  else
    alias_args=()
    if [[ -n "${ACCORD_ANDROID_SIGNING_ALIAS:-}" ]]; then alias_args+=(--ks-key-alias "$ACCORD_ANDROID_SIGNING_ALIAS"); fi
    "$tools/apksigner" sign --ks "$ACCORD_ANDROID_SIGNING_KEYSTORE" "${alias_args[@]}" --out "$tmp/signed.apk" "$tmp/aligned.apk"
  fi
else
  key="$build/development.keystore"
  if [ ! -e "$key" ]; then
    (umask 077; keytool -genkeypair -keystore "$key" -storepass android -keypass android -alias accordcode-development \
      -keyalg RSA -keysize 2048 -validity 10000 -dname "CN=AccordCode Development")
  fi
  "$tools/apksigner" sign --ks "$key" --ks-pass pass:android --key-pass pass:android --ks-key-alias accordcode-development --out "$tmp/signed.apk" "$tmp/aligned.apk"
fi
"$tools/apksigner" verify "$tmp/signed.apk"
"$tools/zipalign" -c -p 4 "$tmp/signed.apk"
if [[ "${ACCORD_ANDROID_RELEASE:-0}" == 1 ]]; then
  python3 -I -B continuity.py --tools "$tools" --previous "$ACCORD_ANDROID_PREVIOUS_APK" \
    --certificate-sha256 "$ACCORD_ANDROID_CERT_SHA256" "$tmp/signed.apk"
fi
if [[ -e "$build/AccordCode.apk" ]]; then
  python3 -I -B - "$PWD" "$tools" "$build/AccordCode.apk" "$tmp/signed.apk" <<'PYCOMPARE'
import sys
from pathlib import Path
sys.path.insert(0,sys.argv[1])
from continuity import continuity
continuity(*map(Path,sys.argv[2:]),expected=None,allow_same=True)
PYCOMPARE
fi
mv -f "$tmp/signed.apk" "$build/AccordCode.apk"
echo "APK: $build/AccordCode.apk"
sha256sum "$build/AccordCode.apk"
