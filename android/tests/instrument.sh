#!/usr/bin/env bash
# Run on an unlocked emulator with AccordCode installed at the workspace picker.
set -euo pipefail
cd "$(dirname "$0")"
sdk=${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}}
tools=$sdk/build-tools/${ANDROID_BUILD_TOOLS:-35.0.0}
platform=$sdk/platforms/android-${ANDROID_PLATFORM:-35}/android.jar
adb=("$sdk/platform-tools/adb" -s "${1:?provide emulator serial}")
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
cp NavigationSmoke.java "$tmp/"
cd "$tmp"
cat >AndroidManifest.xml <<'XML'
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="su.accordcode.smoke">
    <uses-sdk android:minSdkVersion="26" android:targetSdkVersion="34"/>
    <application/>
    <instrumentation android:name=".NavigationSmoke" android:targetPackage="su.accordcode.smoke"/>
</manifest>
XML
"$tools/aapt2" link -I "$platform" --manifest AndroidManifest.xml -o smoke.apk
javac --release 8 -cp "$platform" NavigationSmoke.java
"$tools/d8" --min-api 26 --lib "$platform" NavigationSmoke.class
jar uf smoke.apk classes.dex
"$tools/zipalign" -f 4 smoke.apk aligned.apk
"$tools/apksigner" sign --ks "${ANDROID_USER_HOME:-$HOME/.android}/debug.keystore" --ks-pass pass:android aligned.apk
"${adb[@]}" install -r aligned.apk
"${adb[@]}" shell am instrument -w su.accordcode.smoke/.NavigationSmoke | tee results
grep -q 'result=navigation passed' results
