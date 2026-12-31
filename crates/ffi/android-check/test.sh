#!/usr/bin/env bash
# Runs the check twice on the phone or emulator that adb finds, after build.sh. The
# second run has to find the key that the first one made. Replaces the app if it is there.
set -euo pipefail

apk="$(dirname "$0")/build/outputs/apk/debug/tela-check-debug.apk"
adb="${ANDROID_HOME:?}/platform-tools/adb"
app=zw.tela.check

run() {
  "$adb" shell am instrument -w "$app/.CheckInstrumentation" | tr -d '\r'
}

expect() {
  grep -qF "$2" <<<"$1" || { echo "expected: $2" >&2; exit 1; }
}

# Uninstalling deletes the key too, so the first run has to make one.
"$adb" uninstall "$app" >/dev/null 2>&1 || true
"$adb" install "$apk"

first="$(run)"
echo "$first"
expect "$first" PASSED
expect "$first" "made just now"

"$adb" shell am force-stop "$app"
second="$(run)"
echo "$second"
expect "$second" PASSED
expect "$second" "kept from an earlier run"
expect "$second" "$(grep -A1 '^Public key' <<<"$first" | tail -1)"
