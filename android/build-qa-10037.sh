#!/usr/bin/env bash
# Build the *private QA* app without changing the stable app package.
# Restore the identical runtime payload from the signed delivered 10037 APK
# (android/restore-qa-10037-payload.py) before running.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
: "${ACCORD_ANDROID_SIGNING_KEYSTORE:?Set the existing private QA keystore path}"
: "${ACCORD_ANDROID_SIGNING_PASS_FILE:?Set protected passphrase file path}"
: "${ACCORD_ANDROID_PREVIOUS_APK:?Set the already verified prior QA APK path}"
export ACCORD_ANDROID_SIGNING_ALIAS="${ACCORD_ANDROID_SIGNING_ALIAS:-accordcode-qa}"
export ACCORD_ANDROID_CERT_SHA256=0dbb9850face49509a17641db9c254348e364329867e9d540f70a46030e23f78
export ACCORD_ANDROID_RELEASE=1 ACCORD_REQUIRE_EMBEDDED_LINUX=1 ACCORD_REQUIRE_HEADLESS_JACK_SHIM=1
stage="$(mktemp -d)"
trap 'rm -rf -- "$stage"' EXIT
cp -a "$root/android" "$stage/android"
ln -s "$root/mobile-linux" "$stage/mobile-linux"
rm -rf -- "$stage/android/build"
cp "$root/android/qa/AndroidManifest-10037.xml" "$stage/android/app/src/main/AndroidManifest.xml"
bash "$stage/android/build.sh"
out="$root/android/build/AccordCode-0.0.1-ANDROID-10037-QA.apk"
mkdir -p "$(dirname "$out")"
cp "$stage/android/build/AccordCode.apk" "$out"
printf 'QA APK: %s\n' "$out"
