#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
src=app/src/main/java/su/accordcode/work
javac -d "$tmp" "$src/Endpoint.java" "$src/ConnectionPolicy.java" "$src/LinuxSetup.java" tests/EndpointTest.java tests/SetupTest.java
java -cp "$tmp" su.accordcode.work.EndpointTest
java -cp "$tmp" su.accordcode.work.SetupTest
javac -d "$tmp" "$src/ProviderForm.java" tests/ProviderFormTest.java
java -cp "$tmp" su.accordcode.work.ProviderFormTest
if [ -n "${JSON_JAR:-}" ]; then
  javac -cp "$JSON_JAR:$tmp" -d "$tmp" "$src/ApiClient.java" "$src/ReleaseVersion.java" "$src/Updates.java" tests/ApiTest.java tests/UpdatesTest.java
  java -cp "$JSON_JAR:$tmp" su.accordcode.work.ApiTest
  javac -cp "$JSON_JAR:$tmp" -d "$tmp" "$src/HarnessPolicy.java" "$src/HarnessApi.java" tests/HarnessApiTest.java
  java -cp "$JSON_JAR:$tmp" su.accordcode.work.HarnessApiTest
  java -cp "$JSON_JAR:$tmp" su.accordcode.work.UpdatesTest
  javac -cp "$JSON_JAR:$tmp" -d "$tmp" "$src/QmpProtocol.java" tests/QmpTest.java
  java -cp "$JSON_JAR:$tmp" su.accordcode.work.QmpTest
else
  echo "Optional API fixture: set JSON_JAR=/path/to/org.json.jar"
fi
javac -d "$tmp" "$src/Cidata.java" "$src/RuntimeFiles.java" tests/RuntimeTest.java
java -cp "$tmp" su.accordcode.work.RuntimeTest "$tmp"
javac -cp "$tmp" -d "$tmp" "$src/PinnedDownload.java" "$src/PackageTar.java" tests/PinnedDownloadTest.java
java -cp "$tmp" su.accordcode.work.PinnedDownloadTest "$tmp"
if [ -n "${JSON_JAR:-}" ]; then
  javac -cp "$JSON_JAR:$tmp" -d "$tmp" "$src/RuntimeManifest.java" tests/RuntimeManifestTest.java
  manifest=app/src/main/assets/embedded-guest/runtime-manifest.json
  args=(); if [ -f "$manifest" ]; then args+=("$manifest"); fi
  java -cp "$JSON_JAR:$tmp" su.accordcode.work.RuntimeManifestTest "${args[@]}"
fi
if [ -n "${JSON_JAR:-}" ]; then
  javac -cp "$JSON_JAR:$tmp" -d "$tmp" "$src/GuestProtocol.java" "$src/EngineUpgrade.java" "$src/SeedReader.java" "$src/HarnessSeed.java" "$src/SeedPackageVerifier.java" tests/GuestRepairTest.java
  java -cp "$JSON_JAR:$tmp" su.accordcode.work.GuestRepairTest "$tmp"
fi

javac -d "$tmp" "$src/GuestBootConsole.java" tests/GuestBootConsoleTest.java
java -cp "$tmp" su.accordcode.work.GuestBootConsoleTest
if [ -n "${JSON_JAR:-}" ]; then
  javac -cp "$JSON_JAR:$tmp" -d "$tmp" "$src/PollingInputStream.java" "$src/LinuxFailure.java" tests/PollingInputTest.java
  java -cp "$JSON_JAR:$tmp" su.accordcode.work.PollingInputTest
fi

javac -d "$tmp" "$src/VmMemoryPolicy.java" tests/VmMemoryPolicyTest.java
java -cp "$tmp" su.accordcode.work.VmMemoryPolicyTest

# Launch preference migration compatibility.
javac -d "$tmp" "$src/StartupPrefs.java" tests/StartupPrefsTest.java
java -cp "$tmp" su.accordcode.work.StartupPrefsTest

# Keep the ARM QEMU machine/serial/diagnostics tests free of Android SDK dependencies.
javac -cp "$tmp" -d "$tmp" "$src/VmBootConfig.java" "$src/LinuxFailure.java" "$src/BootDiagnostics.java" tests/VmBootConfigTest.java tests/BootDiagnosticsTest.java
java -cp "$tmp" su.accordcode.work.VmBootConfigTest
java -cp "$tmp" su.accordcode.work.BootDiagnosticsTest "$tmp"

javac -cp "$tmp" -d "$tmp" "$src/EarlyKernelLog.java" "$src/RepairAttestation.java" tests/EarlyKernelLogTest.java tests/RepairAttestationTest.java
java -cp "$tmp" su.accordcode.work.EarlyKernelLogTest "$tmp"
java -cp "$tmp" su.accordcode.work.RepairAttestationTest

# Foreground promotion, permission-result lifecycle and stale preferences.
javac -d "$tmp" "$src/StartupPrefs.java" "$src/LinuxServicePolicy.java" tests/LinuxServicePolicyTest.java
java -cp "$tmp" su.accordcode.work.LinuxServicePolicyTest

javac -d "$tmp" "$src/PreparedImage.java" tests/PreparedImageTest.java
java -cp "$tmp" su.accordcode.work.PreparedImageTest

# Platform-neutral adaptive screen and accent contrast policy.
javac -d "$tmp" "$src/MobileUiPolicy.java" tests/MobileUiPolicyTest.java
java -cp "$tmp" su.accordcode.work.MobileUiPolicyTest

# DNS relay refuses malformed questions and emits bounded transient failure.
javac -d "$tmp" "$src/DnsRelayPolicy.java" tests/AndroidDnsRelayTest.java
java -cp "$tmp" su.accordcode.work.AndroidDnsRelayTest


# OAuth cancellation/URL policy, guest-scoped install receipts, and support-only seed updates.
javac -cp "$tmp" -d "$tmp" "$src/OpenRouterPolicy.java" tests/OpenRouterPolicyTest.java   "$src/HarnessPolicy.java" "$src/HarnessJobs.java" tests/HarnessJobsTest.java   "$src/SeedSupportHash.java" tests/SeedSupportHashTest.java
java -cp "$tmp" su.accordcode.work.OpenRouterPolicyTest
java -cp "$tmp" su.accordcode.work.HarnessJobsTest "$tmp"
java -cp "$tmp" su.accordcode.work.SeedSupportHashTest

# Monotonic per-stage startup deadline and authorized auto-start.
javac -cp "$tmp" -d "$tmp" "$src/LinuxFailure.java" "$src/LinuxBootBudget.java" tests/LinuxBootBudgetTest.java
java -cp "$tmp" su.accordcode.work.LinuxBootBudgetTest
javac -d "$tmp" "$src/PhoneChatUiPolicy.java" tests/PhoneChatUiPolicyTest.java
java -cp "$tmp" su.accordcode.work.PhoneChatUiPolicyTest
