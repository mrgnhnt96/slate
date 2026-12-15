#!/usr/bin/env bash
# Proves slate touches a phone through its OS, from the computer and never
# inside the app: real taps, long presses and swipes, and the Back and Home
# buttons. The slate_flutter example is the app, on an Android phone or
# emulator over adb (`adb shell input`).
#
# It checks that
#   - a test file of taps, a double tap, a long press and swipes like a
#     finger passes through `slate drive --to` (packages/slate_flutter/
#     example/os-taps.slate), and so do a click and a drag the app's server
#     doesn't do, which go to the OS instead;
#   - a tap like a finger on the name field shows the keyboard, and `back`
#     hides it;
#   - `home` leaves the app for the launcher.
#
#   scripts/prove-os-taps.sh [--android SERIAL] [--out DIR]
#
# It uses the only adb device unless --android picks one. It builds the
# example with `flutter` (or $FLUTTER) and slate with cargo; adb comes from
# PATH or $ANDROID_HOME. Connections are kept in DIR/slate-home, not ~/.slate.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/target/slate-proof/os-taps"
serial=""
while [ $# -gt 0 ]; do
  case "$1" in
    --android) serial="${2:-}"; shift ;;
    --out) out="$2"; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
mkdir -p "$out"
out="$(cd "$out" && pwd)"
cd "$root"

flutter="${FLUTTER:-flutter}"
export PATH="$PATH:${ANDROID_HOME:-$HOME/Library/Android/sdk}/platform-tools"
export SLATE_HOME="$out/slate-home"
slate="$root/target/release/slate"
example="$root/packages/slate_flutter/example"
package=dev.slate.slate_flutter_example

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

# Whether the soft keyboard shows now.
keyboard_shows() {
  adb shell dumpsys input_method | grep -q 'mInputShown=true'
}

# The window that has the focus, as dumpsys window writes it.
focused_window() {
  adb shell dumpsys window | sed -n 's/.*mCurrentFocus=\(.*\)/\1/p' | tr -d '\r' | head -1
}

# Plays a steps file (JSON) given as its text.
steps() {
  local name="$1" json="$2"
  printf '%s\n' "$json" > "$dir/$name.json"
  "$slate" drive --to android --steps "$dir/$name.json" --out "$dir/$name" > "$dir/$name.log" 2>&1 \
    || fail "$name: $(tail -3 "$dir/$name.log")"
}

echo "building slate"
cargo build --quiet --release -p slate-cli

[ -n "$serial" ] || serial="$(adb devices | awk 'NR > 1 && $2 == "device" { print $1 }' | head -1)"
[ -n "$serial" ] || fail "no Android device; start one or pass --android SERIAL"
export ANDROID_SERIAL="$serial"
dir="$out/android"
rm -rf "$dir" && mkdir -p "$dir"
echo "android ($serial, $(adb shell getprop ro.product.model | tr -d '\r'), API $(adb shell getprop ro.build.version.sdk | tr -d '\r')):"
(cd "$example" && "$flutter" build apk --debug > "$dir/build.log" 2>&1) || fail "flutter build apk --debug: $dir/build.log"
adb install -r "$example/build/app/outputs/flutter-apk/app-debug.apk" > /dev/null

# Taps, long presses and swipes, on a fresh launch.
"$slate" connect --android "$package" --serial "$serial" --as android > /dev/null
"$slate" drive --to android --steps "$example/os-taps.slate" --out "$dir/drive" > "$dir/drive.log" 2>&1 \
  || fail "os-taps.slate: $(tail -5 "$dir/drive.log")"
echo "  os-taps.slate: tap, double tap, click, long press, scroll and drag like a finger passed"
echo "  shot: $dir/drive/end.png"

# Back: a tap like a finger on the field brings the keyboard up, and Back
# puts it away.
steps keyboard '[{"click": {"node": "name", "os": true}}, {"wait": 1000}]'
keyboard_shows || fail "a tap like a finger on the name field showed no keyboard"
echo "  a tap like a finger on #name: the keyboard shows"
steps back '["back", {"wait": 1000}]'
! keyboard_shows || fail "back left the keyboard up"
echo "  back: the keyboard is gone"

# Home: the launcher takes the focus from the app.
[[ "$(focused_window)" == *"$package"* ]] || fail "the app isn't focused before home: $(focused_window)"
steps home '["home", {"wait": 1500}]'
focus="$(focused_window)"
[[ "$focus" != *"$package"* ]] || fail "home left the app focused: $focus"
echo "  home: the focus went to $focus"
"$slate" disconnect --as android > /dev/null

echo "ok: $out"
