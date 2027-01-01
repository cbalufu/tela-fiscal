#!/usr/bin/env bash
# Runs both test apps on the phone or emulator that adb finds, after build.sh. Replaces the
# apps if they are there. Never contacts ZIMRA: `fake-fdms` on this computer stands in.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
adb="${ANDROID_HOME:?}/platform-tools/adb"

run() {
  "$adb" shell am instrument -w "$@" | tr -d '\r'
}

expect() {
  grep -qF "$2" <<<"$1" || { echo "expected: $2" >&2; exit 1; }
}

# Uninstalling deletes the keys too, so that each app has to make a new one.
install() {
  "$adb" uninstall "zw.tela.$1" >/dev/null 2>&1 || true
  "$adb" install "$here/$1/build/outputs/apk/debug/$1-debug.apk"
}

# The check, twice. The second run has to find the key that the first one made.
check() {
  local app=zw.tela.check first second
  install check
  first="$(run "$app/.CheckInstrumentation")"
  echo "$first"
  expect "$first" PASSED
  expect "$first" "made just now"

  "$adb" shell am force-stop "$app"
  second="$(run "$app/.CheckInstrumentation")"
  echo "$second"
  expect "$second" PASSED
  expect "$second" "kept from an earlier run"
  expect "$second" "$(grep -A1 '^Public key' <<<"$first" | tail -1)"
}

# A whole day through the library, with the connection cut and the app stopped halfway.
day() {
  local address port root line report app=zw.tela.day
  install day
  cargo build --quiet --locked --manifest-path "$here/../../fake-fdms/Cargo.toml" --example serve
  coproc FDMS { "$here/../../../target/debug/examples/serve"; }
  read -r address <&"${FDMS[0]}"
  port="${address##*:}"
  root=""
  while read -r line <&"${FDMS[0]}"; do
    root+="$line"$'\n'
    [[ "$line" != *"END CERTIFICATE"* ]] || break
  done
  root="$(base64 -w0 <<<"$root")"

  part() {
    echo "Day: $1"
    local report
    report="$(run -e part "$1" -e address "$address" -e root "$root" "$app/.DayInstrumentation")"
    echo "$report"
    expect "$report" PASSED
    "$adb" shell am force-stop "$app"
  }

  "$adb" reverse "tcp:$port" "tcp:$port" >/dev/null
  part morning
  "$adb" reverse --remove "tcp:$port"
  part offline
  "$adb" reverse "tcp:$port" "tcp:$port" >/dev/null
  part evening

  # These ask for the connection to be cut, and the first also to be put back.
  asking() {
    echo "Day: $1"
    report="$("$adb" shell am instrument -r -w -e part "$1" -e address "$address" \
      -e root "$root" "$app/.DayInstrumentation" </dev/null | sed -u 's/\r//' | while read -r line; do
      case "$line" in
        *connection=off) "$adb" reverse --remove "tcp:$port" ;;
        *connection=on) "$adb" reverse "tcp:$port" "tcp:$port" >/dev/null ;;
      esac
      echo "$line"
    done)"
    echo "$report"
    expect "$report" PASSED
    "$adb" shell am force-stop "$app"
  }
  asking test-day
  asking outage-start
  "$adb" reverse "tcp:$port" "tcp:$port" >/dev/null
  part outage-end
  "$adb" reverse --remove "tcp:$port"

  # What arrived, as the other side has it.
  exec {FDMS[1]}>&-
  read -r line <&"${FDMS[0]}"
  echo "$line"
  expect "$line" "receipts 19 closes 3"
}

for test in "${@:-check day}"; do
  for one in $test; do "$one"; done
done
