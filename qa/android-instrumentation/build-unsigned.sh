#!/usr/bin/env bash
# No Gradle, keytool, signing, install, target build, downloads or production changes.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: "${JAVA_HOME:?JDK 21}" "${ANDROID_JAR:?SDK platform 35 android.jar}" "${BUILD_TOOLS:?SDK build-tools 36 directory}"
out=${1:-$(mktemp -d)}; mkdir -p "$out"; out=$(cd "$out" && pwd)
[[ -z $(ls -A "$out") ]] || { echo "Use an empty output directory" >&2; exit 2; }
export PATH="$JAVA_HOME/bin:$PATH"
PYTHONDONTWRITEBYTECODE=1 python3 "$here/host/driver_selftest.py"
mkdir "$out/classes" "$out/dex" "$out/host"
javac --release 17 -d "$out/host" "$here/src/qa/accordcode/android/Fixture.java" "$here/host/FixtureSelfTest.java"
java -cp "$out/host" qa.accordcode.android.FixtureSelfTest
javac --release 8 -cp "$ANDROID_JAR" -d "$out/classes" "$here"/src/qa/accordcode/android/*.java
jar --create --file "$out/test.jar" -C "$out/classes" .
"$BUILD_TOOLS/d8" --min-api 30 --lib "$ANDROID_JAR" --output "$out/dex" "$out/test.jar"
"$BUILD_TOOLS/aapt2" link -I "$ANDROID_JAR" --manifest "$here/AndroidManifest.xml" -o "$out/manifest.apk"
python3 - "$out" <<'PY'
import os,sys,zipfile
p=sys.argv[1]
with zipfile.ZipFile(p+'/manifest.apk') as src,zipfile.ZipFile(p+'/instrumentation-UNSIGNED.apk','w') as dst:
    vals={n:src.read(n) for n in src.namelist()}
    with open(p+'/dex/classes.dex','rb') as dex: vals['classes.dex']=dex.read()
    for n,b in sorted(vals.items()):
        z=zipfile.ZipInfo(n,(2000,1,1,0,0,0));z.external_attr=0o100644<<16
        dst.writestr(z,b,compress_type=zipfile.ZIP_DEFLATED)
PY
"$BUILD_TOOLS/aapt2" dump badging "$out/instrumentation-UNSIGNED.apk" | head -n 8
echo "Compile/dex pass. Unsigned, not installable as-is: $out/instrumentation-UNSIGNED.apk"
