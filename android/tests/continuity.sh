#!/usr/bin/env bash
# SDK-backed smoke test with disposable Android identities, no guest payloads.
set -euo pipefail
cd "$(dirname "$0")/../.."
sdk="${ANDROID_SDK_ROOT:-${ANDROID_HOME:-$HOME/Android/Sdk}}"
tools="$sdk/build-tools/${ANDROID_BUILD_TOOLS:-35.0.0}"
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$tmp/android"
git archive HEAD android | tar -xf - -C "$tmp"
cd "$tmp"
unset ACCORD_ANDROID_SIGNING_KEYSTORE ACCORD_ANDROID_SIGNING_PASS_FILE ACCORD_ANDROID_SIGNING_ALIAS
unset ACCORD_ANDROID_RELEASE ACCORD_REQUIRE_EMBEDDED_LINUX ACCORD_REQUIRE_HEADLESS_JACK_SHIM
bash android/build.sh
apk=android/build/AccordCode.apk
cp "$apk" old.apk
cert=$("$tools/apksigner" verify --print-certs old.apk | awk '/^Signer #1 certificate SHA-256 digest: /{print $NF}')
sed -i -E 's/versionCode="([0-9]+)"/versionCode="10011"/' android/app/src/main/AndroidManifest.xml
bash android/build.sh
verify() {
    python3 -IB android/continuity.py --tools "$tools" --previous "$1" --certificate-sha256 "$2" "$3"
}
reject() {
    if "$@" >"$tmp/refused" 2>&1; then echo "Unexpected acceptance" >&2; exit 1; fi
}
verify old.apk "$cert" "$apk"
reject verify "$apk" "$cert" "$apk"
reject verify "$apk" "$cert" old.apk
reject verify old.apk "$(printf '%064d' 0)" "$apk"
cp "$apk" corrupted.apk
python3 - <<'PY'
from pathlib import Path
p=Path("corrupted.apk")
data=bytearray(p.read_bytes())
data[200]^=1
p.write_bytes(data)
PY
reject verify old.apk "$cert" corrupted.apk
reject env ACCORD_ANDROID_RELEASE=1 bash android/build.sh
keytool -genkeypair -keystore other.jks -storepass android -keypass android -alias other -keyalg RSA \
    -keysize 2048 -validity 10 -dname "CN=Disposable Fixture"
"$tools/apksigner" sign --ks other.jks --ks-pass pass:android --out other.apk "$apk"
"$tools/apksigner" verify other.apk
reject verify old.apk "$cert" other.apk
# Re-link the same code and key under a different existing package.
mv "$apk" next.apk
sed -i 's/package="su.accordcode.agent"/package="su.accordcode.agent.qa"/' android/app/src/main/AndroidManifest.xml
bash android/build.sh
reject verify old.apk "$cert" "$apk"
echo "Android continuity passed. Same signer accepted. Duplicate, downgrade, wrong certificate, corruption, missing key, alternate signer and package rejected."
