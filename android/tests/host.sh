#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
src=app/src/main/java/su/accordcode/work
javac -d "$tmp" "$src/Endpoint.java" "$src/ConnectionPolicy.java" "$src/LinuxSetup.java" tests/EndpointTest.java tests/SetupTest.java
java -cp "$tmp" su.accordcode.work.EndpointTest
java -cp "$tmp" su.accordcode.work.SetupTest
if [ -n "${JSON_JAR:-}" ]; then
  javac -cp "$JSON_JAR:$tmp" -d "$tmp" "$src/ApiClient.java" "$src/ReleaseVersion.java" "$src/Updates.java" tests/ApiTest.java tests/UpdatesTest.java
  java -cp "$JSON_JAR:$tmp" su.accordcode.work.ApiTest
  java -cp "$JSON_JAR:$tmp" su.accordcode.work.UpdatesTest
else
  echo "Optional API fixture: set JSON_JAR=/path/to/org.json.jar"
fi
javac -d "$tmp" "$src/Cidata.java" "$src/RuntimeFiles.java" tests/RuntimeTest.java
java -cp "$tmp" su.accordcode.work.RuntimeTest "$tmp"
