#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
: "${JSON_JAR:?Set JSON_JAR to an org.json jar}"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
base=android/app/src/main/java/su/accordcode/work
mkdir -p "$tmp"/{scripts,desktop} "$tmp/$base"
cp scripts/{release.py,install.sh} "$tmp/scripts/"
cp desktop/release_client.py "$tmp/desktop/"
cp "$base"/{Updates,ReleaseVersion}.java "$tmp/$base/"
openssl genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:3072 -out "$tmp/test.key" 2>/dev/null
openssl pkey -in "$tmp/test.key" -pubout -out "$tmp/test.pub"
openssl pkcs8 -topk8 -in "$tmp/test.key" -outform DER -nocrypt -out "$tmp/fixture.der"
python3 -IB "$tmp/scripts/release.py" pin "$tmp/test.pub"
javac --release 8 -cp "$JSON_JAR" -d "$tmp" "$tmp/$base"/*.java android/tests/SignedUpdatesTest.java
java -cp "$JSON_JAR:$tmp" su.accordcode.work.SignedUpdatesTest "$tmp/fixture.der"
