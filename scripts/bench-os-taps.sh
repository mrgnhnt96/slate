#!/usr/bin/env bash
# Times slate's OS taps on an Android emulator or phone and on an iOS
# simulator, with `slate bench os-taps`: connecting, the first tap, then tap,
# swipe, the OS screen read, Back and Home, each --reps times (30 unless
# given after --), with p50 and p95. docs/os-taps-speed.md has the results
# and says what each time includes.
#
# On each device it installs the slate_flutter example afresh (built with
# `flutter`, or $FLUTTER), launches it so it's the app in front, and benches.
# With --keep-app it launches the example already installed instead.
#
#   scripts/bench-os-taps.sh [--android SERIAL] [--simulator UDID] [--out DIR] [--keep-app] [-- BENCH ARGS]
#
# With neither --android nor --simulator it does both, on the only adb
# device and the only booted simulator. Each device's results go to
# DIR/<android|simulator>.md, its table and the row for the doc, and
# DIR/<android|simulator>.json, every time taken.
#
# Example: scripts/bench-os-taps.sh --android emulator-5554 -- --reps 50
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/target/slate-bench/os-taps"
serial="" device="" android=0 simulator=0 keep=0
while [ $# -gt 0 ]; do
  case "$1" in
    --android) android=1 serial="${2:-}"; shift ;;
    --simulator) simulator=1 device="${2:-}"; shift ;;
    --out) out="$2"; shift ;;
    --keep-app) keep=1 ;;
    --) shift; break ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
if [ $((android + simulator)) = 0 ]; then
  android=1 simulator=1
fi
mkdir -p "$out"
out="$(cd "$out" && pwd)"
cd "$root"

flutter="${FLUTTER:-flutter}"
export PATH="$PATH:${ANDROID_HOME:-$HOME/Library/Android/sdk}/platform-tools"
slate="$root/target/release/slate"
example="$root/packages/slate_flutter/example"
package=dev.slate.slate_flutter_example
bundle=dev.slate.slateFlutterExample

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

echo "building slate"
cargo build --quiet --release -p slate-cli

# Benches one device, the rest of the command line going to the bench.
bench() {
  local name="$1" id="$2"
  shift 2
  "$slate" bench os-taps --device "$id" --json "$out/$name.json" "$@" | tee "$out/$name.md"
}

if [ "$android" = 1 ]; then
  [ -n "$serial" ] || serial="$(adb devices | awk 'NR > 1 && $2 == "device" { print $1 }' | head -1)"
  [ -n "$serial" ] || fail "no Android device; start one or pass --android SERIAL"
  export ANDROID_SERIAL="$serial"
  echo "android ($serial, $(adb shell getprop ro.product.model | tr -d '\r'), API $(adb shell getprop ro.build.version.sdk | tr -d '\r')):"
  if [ "$keep" = 0 ]; then
    (cd "$example" && "$flutter" build apk --debug > "$out/android-build.log" 2>&1) \
      || fail "flutter build apk --debug: $out/android-build.log"
    adb uninstall "$package" > /dev/null 2>&1 || true
    adb install "$example/build/app/outputs/flutter-apk/app-debug.apk" > /dev/null
  fi
  adb shell monkey -p "$package" -c android.intent.category.LAUNCHER 1 > /dev/null 2>&1 \
    || fail "$package isn't installed on $serial; leave out --keep-app to install it"
  sleep 3
  bench android "$serial" "$@"
fi

if [ "$simulator" = 1 ]; then
  command -v idb > /dev/null \
    || fail "idb isn't installed; brew install facebook/fb/idb-companion && pipx install fb-idb"
  if [ -z "$device" ]; then
    device="$(xcrun simctl list devices booted -j | python3 -c '
import json, sys
booted = [d["udid"] for ds in json.load(sys.stdin)["devices"].values() for d in ds if d["state"] == "Booted"]
print(booted[0] if len(booted) == 1 else "")')"
    [ -n "$device" ] || fail "boot exactly one simulator, or pass --simulator UDID"
  fi
  echo "iOS simulator ($device):"
  if [ "$keep" = 0 ]; then
    (cd "$example" && "$flutter" build ios --simulator --debug > "$out/simulator-build.log" 2>&1) \
      || fail "flutter build ios --simulator --debug: $out/simulator-build.log"
    xcrun simctl uninstall "$device" "$bundle" > /dev/null 2>&1 || true
    xcrun simctl install "$device" "$example/build/ios/iphonesimulator/Runner.app"
  fi
  xcrun simctl launch --terminate-running-process "$device" "$bundle" > /dev/null \
    || fail "$bundle isn't installed on $device; leave out --keep-app to install it"
  sleep 3
  bench simulator "$device" "$@"
fi

echo "ok: $out"
