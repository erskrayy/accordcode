#!/usr/bin/env bash
# Host-only local TLS/OAuth fixture suite; no live provider credentials.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${ANDROID_SDK_ROOT:?Set official Android SDK root}"
: "${JSON_JAR:?Set host-only org.json jar path}"
sdk="$ANDROID_SDK_ROOT/platforms/android-35/android.jar"
src=app/src/main/java/su/accordcode/work
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
keytool -genkeypair -alias localhost -keyalg RSA -keysize 2048 -validity 2 -dname CN=localhost -ext SAN=dns:localhost -storetype PKCS12 -keystore "$tmp/fixture.p12" -storepass fixture-pass -keypass fixture-pass >/dev/null 2>&1
javac -cp "$JSON_JAR:$sdk" -d "$tmp" "$src"/{PhoneChatRepository,PhoneChatStore,PhoneChatClient,WorkspaceExecutionClient,Endpoint,ApiClient,OpenRouterOAuth,ProviderAuthCrypto,AuthJson}.java app/src/main/java/dev/accordcode/inference/*.java tests/{PhoneChatTest,UnifiedPhoneChatTest,NativePhoneProtocolTest,OpenRouterOAuthFixture}.java
for t in PhoneChatTest UnifiedPhoneChatTest NativePhoneProtocolTest OpenRouterOAuthFixture; do
 java --add-modules jdk.httpserver -cp "$tmp:$JSON_JAR" "su.accordcode.work.$t" "$tmp/fixture.p12"
done
