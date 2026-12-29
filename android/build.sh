#!/usr/bin/env bash
# Minimal dependency-free native Android build using the official installed Android SDK.
set -euo pipefail
cd "$(dirname -- "$0")"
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
command -v zip >/dev/null
build="$PWD/build"
mkdir -p "$build"
tmp="$(mktemp -d "$build/.compile.XXXXXX")"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp/gen" "$tmp/classes" "$tmp/dex"
"$tools/aapt2" compile --dir app/src/main/res -o "$tmp/resources.zip"
"$tools/aapt2" link --manifest app/src/main/AndroidManifest.xml -I "$platform" \
  --java "$tmp/gen" -o "$tmp/resources.apk" "$tmp/resources.zip"
mapfile -d '' sources < <(find app/src/main/java "$tmp/gen" -name '*.java' -print0)
javac -encoding UTF-8 --release 8 -classpath "$platform" -d "$tmp/classes" "${sources[@]}"
jar cf "$tmp/classes.jar" -C "$tmp/classes" .
"$tools/d8" --min-api 26 --lib "$platform" --output "$tmp/dex" "$tmp/classes.jar"
(cd "$tmp/dex" && zip -q -j "$tmp/resources.apk" classes*.dex)
"$tools/zipalign" -f -p 4 "$tmp/resources.apk" "$tmp/aligned.apk"
# A generated development key is not a production signing key. Retain it to update local test installs.
if [ -n "${ACCORD_ANDROID_SIGNING_KEYSTORE:-}" ]; then
  [ -f "$ACCORD_ANDROID_SIGNING_KEYSTORE" ] || { echo "Signing keystore missing" >&2; exit 1; }
  # apksigner prompts securely when needed; no password in args, logs or source.
  "$tools/apksigner" sign --ks "$ACCORD_ANDROID_SIGNING_KEYSTORE" --out "$tmp/signed.apk" "$tmp/aligned.apk"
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
mv -f "$tmp/signed.apk" "$build/AccordCode.apk"
echo "APK: $build/AccordCode.apk"
sha256sum "$build/AccordCode.apk"
