#!/usr/bin/env bash
# Runs a PREINSTALLED compatible pair on an explicitly named disposable AVD only.
set -euo pipefail
: "${ANDROID_SERIAL:?set a disposable emulator serial}" "${QA_DISPOSABLE:?set YES for the disposable wiped-at-creation AVD}"
[[ "$QA_DISPOSABLE" == YES ]] || exit 2
adb -s "$ANDROID_SERIAL" get-state | grep -qx device
prop(){ adb -s "$ANDROID_SERIAL" shell getprop "$1" | tr -d '\r'; }
[[ "$(prop ro.kernel.qemu)" == 1 || "$(prop ro.boot.qemu)" == 1 ]] || { echo "Refusing physical/non-emulator target"; exit 2; }
[[ "$(prop sys.boot_completed)" == 1 ]] || { echo "UNAVAILABLE: Android not booted"; exit 2; }
(( $(prop ro.build.version.sdk) >= 30 )) || { echo "UNAVAILABLE: API 30+ required"; exit 2; }
pkg=su.accordcode.agent.harnessqa
runner=qa.accordcode.android.instrumentation/qa.accordcode.android.HostRunner
target_code=${QA_TARGET_VERSION_CODE:-10018}
[[ "$target_code" == 10016 || "$target_code" == 10017 || "$target_code" == 10018 ]] || { echo "UNAVAILABLE: unsupported QA_TARGET_VERSION_CODE"; exit 2; }
adb -s "$ANDROID_SERIAL" shell dumpsys package "$pkg" | grep -E "^ *versionCode=$target_code([^0-9]|$)" >/dev/null || { echo "UNAVAILABLE: install intended QA build $target_code in this AVD first"; exit 2; }
adb -s "$ANDROID_SERIAL" shell pm list instrumentation | tr -d '\r' | grep -Fx "instrumentation:$runner (target=$pkg)" >/dev/null || { echo "UNAVAILABLE: matching owner-supplied preinstalled instrumentation required; no sign/install performed"; exit 2; }
cases=("$@"); ((${#cases[@]})) || cases=(rotation split ime restore reconnect duplicate-post guest-cycle)
rc=0
for c in "${cases[@]}"; do
  case "$c" in rotation|split|ime|restore|reconnect|duplicate-post|guest-cycle) ;; *) echo "unknown case: $c"; exit 2;; esac
  guest=no
  if [[ "$c" == guest-cycle ]]; then
    if [[ "${QA_PRESEEDED_GUEST:-}" != YES ]]; then echo "ACCORD_QA guest-cycle UNAVAILABLE explicitly opt in on an offline preseeded disposable guest"; [[ $rc == 0 ]] && rc=2; continue; fi
    guest=yes
  fi
  if ! result=$(adb -s "$ANDROID_SERIAL" shell am instrument -w -r -e disposable yes -e case "$c" -e guestFixture "$guest" "$runner" 2>&1); then printf '%s\n' "$result"; rc=1; continue; fi
  printf '%s\n' "$result"
  if grep -Eq "^ACCORD_QA $c PASS([[:space:]]|$)" <<<"$result"; then continue; fi
  if grep -Eq "^ACCORD_QA $c UNAVAILABLE([[:space:]]|$)" <<<"$result"; then [[ $rc == 0 ]] && rc=2; else rc=1; fi
done
exit "$rc"
