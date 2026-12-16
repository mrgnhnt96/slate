#!/usr/bin/env bash
# Proves slate touches a phone through its OS, from the computer and never
# inside the app: real taps, long presses and swipes, and the Back and Home
# buttons. The slate_flutter example is the app, on an Android phone or
# emulator over adb (`adb shell input`), on an iOS simulator over idb
# (`idb ui`) and on a real iPhone over CoreDevice's HID service on iOS 27
# or later, or WebDriverAgent from iOS 17 (a pymobiledevice3 worker run
# with uv either way).
#
# On each device it checks that
#   - a test file of taps, a double tap, a long press and swipes like a
#     finger passes through `slate drive --to` (packages/slate_flutter/
#     example/os-taps.slate), and so do a click and a drag the app's server
#     doesn't do, which go to the OS instead;
#   - Back works: on Android a tap like a finger on the name field shows the
#     keyboard and `back` hides it; on iOS, which has no Back button, a tap
#     like a finger opens the details page and `back` (a swipe in from the
#     left edge) closes it;
#   - `home` leaves the app: for the launcher on Android, for the home
#     screen on the simulator; on an iPhone the app stops answering, as iOS
#     suspends an app that isn't in front, while it still runs;
#   - a permission prompt the OS draws over the app, which the app's tree
#     never has, is found by its label and its Allow tapped (`tap os
#     "Allow"`, packages/slate_flutter/example/os-dialog.slate), and the OS
#     then holds the permission as granted.
#
# The example is installed afresh on each device, so the OS asks again.
#
#   scripts/prove-os-taps.sh [--android SERIAL] [--simulator UDID] [--iphone UDID] [--out DIR]
#
# With none of --android, --simulator and --iphone it does Android and the
# simulator, on the only adb device and the booted simulator. It builds the
# example with `flutter` (or $FLUTTER) and slate with cargo; adb comes from
# PATH or $ANDROID_HOME, idb from PATH (brew install facebook/fb/idb-companion
# && pipx install fb-idb). The iPhone needs uv (brew install uv) and iproxy
# (brew install libimobiledevice), Developer Mode on, this Mac trusted, the
# phone unlocked with Auto-Lock off, and Xcode signed in to the example's
# team to sign its release build. Connections are kept in DIR/slate-home, not ~/.slate.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/target/slate-proof/os-taps"
serial="" device="" iphone_udid="" android=0 simulator=0 iphone=0
while [ $# -gt 0 ]; do
  case "$1" in
    --android) android=1 serial="${2:-}"; shift ;;
    --simulator) simulator=1 device="${2:-}"; shift ;;
    --iphone) iphone=1 iphone_udid="${2:-}"; shift ;;
    --out) out="$2"; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
if [ $((android + simulator + iphone)) = 0 ]; then
  android=1 simulator=1
fi
mkdir -p "$out"
out="$(cd "$out" && pwd)"
cd "$root"

flutter="${FLUTTER:-flutter}"
export PATH="$PATH:${ANDROID_HOME:-$HOME/Library/Android/sdk}/platform-tools"
export SLATE_HOME="$out/slate-home"
slate="$root/target/release/slate"
example="$root/packages/slate_flutter/example"
package=dev.slate.slate_flutter_example
bundle=dev.slate.slateFlutterExample

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

# Plays a steps file (JSON) given as its text over a connection.
steps() {
  local to="$1" name="$2" json="$3"
  printf '%s\n' "$json" > "$dir/$name.json"
  "$slate" drive --to "$to" --steps "$dir/$name.json" --out "$dir/$name" > "$dir/$name.log" 2>&1 \
    || fail "$name: $(tail -3 "$dir/$name.log")"
}

# Plays os-taps.slate over a connection.
os_taps() {
  local to="$1"
  "$slate" drive --to "$to" --steps "$example/os-taps.slate" --out "$dir/drive" > "$dir/drive.log" 2>&1 \
    || fail "os-taps.slate: $(tail -5 "$dir/drive.log")"
  echo "  os-taps.slate: tap, double tap, click, long press, scroll and drag like a finger passed"
  echo "  shot: $dir/drive/end.png"
}

# Plays os-dialog.slate over a connection: Allow on the permission prompt.
os_dialog() {
  local to="$1"
  "$slate" drive --to "$to" --steps "$example/os-dialog.slate" --out "$dir/dialog" > "$dir/dialog.log" 2>&1 \
    || fail "os-dialog.slate: $(tail -5 "$dir/dialog.log")"
  echo "  os-dialog.slate: tap os \"Allow\" found the permission prompt's button by its label and tapped it"
  echo "  shot: $dir/dialog/granted.png"
}

# Whether the app's tree, saved to a file, has a node with this id.
has_node() {
  local to="$1" id="$2" file="$dir/tree-$RANDOM.json"
  "$slate" tree --to "$to" --out "$file" > /dev/null
  grep -q "\"id\": \"$id\"" "$file"
}

echo "building slate"
cargo build --quiet --release -p slate-cli

if [ "$android" = 1 ]; then
  [ -n "$serial" ] || serial="$(adb devices | awk 'NR > 1 && $2 == "device" { print $1 }' | head -1)"
  [ -n "$serial" ] || fail "no Android device; start one or pass --android SERIAL"
  export ANDROID_SERIAL="$serial"
  dir="$out/android"
  rm -rf "$dir" && mkdir -p "$dir"

  # Whether the soft keyboard shows now.
  keyboard_shows() {
    grep -q 'mInputShown=true' <<< "$(adb shell dumpsys input_method)"
  }

  # The window that has the focus, as dumpsys window writes it.
  focused_window() {
    adb shell dumpsys window | sed -n 's/.*mCurrentFocus=\(.*\)/\1/p' | tr -d '\r' | head -1
  }

  echo "android ($serial, $(adb shell getprop ro.product.model | tr -d '\r'), API $(adb shell getprop ro.build.version.sdk | tr -d '\r')):"
  (cd "$example" && "$flutter" build apk --debug > "$dir/build.log" 2>&1) || fail "flutter build apk --debug: $dir/build.log"
  adb uninstall "$package" > /dev/null 2>&1 || true
  adb install "$example/build/app/outputs/flutter-apk/app-debug.apk" > /dev/null

  # Taps, long presses and swipes, on a fresh launch.
  "$slate" connect --android "$package" --serial "$serial" --as android > /dev/null
  os_taps android

  # The permission prompt: notifications from Android 13, the camera before.
  permission=android.permission.CAMERA
  [ "$(adb shell getprop ro.build.version.sdk | tr -d '\r')" -lt 33 ] || permission=android.permission.POST_NOTIFICATIONS
  os_dialog android
  adb shell dumpsys package "$package" | grep -q "$permission: granted=true" \
    || fail "the prompt was tapped, but Android doesn't hold $permission as granted"
  echo "  Android holds $permission as granted"

  # Back: a tap like a finger on the field brings the keyboard up, and Back
  # puts it away.
  steps android keyboard '[{"click": {"node": "name", "os": true}}, {"wait": 1000}]'
  keyboard_shows || fail "a tap like a finger on the name field showed no keyboard"
  echo "  a tap like a finger on #name: the keyboard shows"
  steps android back '["back", {"wait": 1000}]'
  ! keyboard_shows || fail "back left the keyboard up"
  echo "  back: the keyboard is gone"

  # Home: the launcher takes the focus from the app.
  [[ "$(focused_window)" == *"$package"* ]] || fail "the app isn't focused before home: $(focused_window)"
  steps android home '["home", {"wait": 1500}]'
  focus="$(focused_window)"
  [[ "$focus" != *"$package"* ]] || fail "home left the app focused: $focus"
  echo "  home: the focus went to $focus"
  "$slate" disconnect --as android > /dev/null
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
  dir="$out/simulator"
  rm -rf "$dir" && mkdir -p "$dir"

  # The label of the application in front, as idb's accessibility tree has it.
  front_app() {
    idb ui describe-all --udid "$device" --json \
      | python3 -c 'import json, sys; print(next((e.get("AXLabel") or "" for e in json.load(sys.stdin) if e.get("type") == "Application"), ""))'
  }

  echo "iOS simulator ($device, $(idb describe --udid "$device" --json | python3 -c 'import json, sys; d = json.load(sys.stdin); print(d["name"] + ", " + d["os_version"])')):"
  (cd "$example" && "$flutter" build ios --simulator --debug > "$dir/build.log" 2>&1) \
    || fail "flutter build ios --simulator --debug: $dir/build.log"
  xcrun simctl uninstall "$device" "$bundle" > /dev/null 2>&1 || true
  xcrun simctl install "$device" "$example/build/ios/iphonesimulator/Runner.app"

  # Taps, long presses and swipes, on a fresh launch.
  "$slate" connect --simulator "$bundle" --device "$device" --as simulator > /dev/null
  os_taps simulator

  # The notification prompt, which only the OS's screen has. The app says
  # Permission: granted only when iOS answers that it was allowed.
  os_dialog simulator

  # Back: a tap like a finger opens the details page, and Back, a swipe in
  # from the left edge, goes back from it. The page has to have finished
  # sliding in, or the swipe lands on the animation and is lost.
  steps simulator details '[{"click": {"node": "details", "os": true}}, {"until": {"select": "#details-page"}}, {"wait": 1000}]'
  has_node simulator details-page || fail "a tap like a finger on #details didn't open the details page"
  echo "  a tap like a finger on #details: the details page shows"
  steps simulator back '["back", {"wait": 1000}]'
  ! has_node simulator details-page || fail "back left the details page up"
  has_node simulator add || fail "back didn't come back to the example screen"
  echo "  back: the details page is gone"

  # Home: the home screen takes the app's place in front.
  app="$(front_app)"
  [ "$app" = "Slate Flutter" ] || fail "the app isn't in front before home: ${app:-nothing}"
  steps simulator home '["home", {"wait": 1500}]'
  app="$(front_app)"
  [ "$app" != "Slate Flutter" ] || fail "home left the app in front"
  echo "  home: the home screen is in front"
  "$slate" disconnect --as simulator > /dev/null
fi

if [ "$iphone" = 1 ]; then
  [ -n "$iphone_udid" ] || fail "--iphone needs the phone's udid (xcrun devicectl list devices)"
  command -v uv > /dev/null || fail "uv isn't installed; brew install uv"
  command -v iproxy > /dev/null || fail "iproxy isn't installed; brew install libimobiledevice"
  dir="$out/iphone"
  rm -rf "$dir" && mkdir -p "$dir"

  # What the saved connection says, by its key: the port or the app's pid.
  connection() {
    python3 -c 'import json, sys; c = json.load(open(sys.argv[1])); print(c["link"].get(sys.argv[2]) or c.get(sys.argv[2]) or "")' \
      "$SLATE_HOME/connections/iphone.json" "$1"
  }

  # Whether the app's server answers at all, in a few seconds: iOS suspends
  # an app that isn't in front, and then it doesn't.
  answers() {
    [ "$(curl -s -o /dev/null --max-time 5 -w '%{http_code}' "http://127.0.0.1:$(connection port)/info" || true)" != 000 ]
  }

  xcrun devicectl list devices -q --json-output "$dir/devices.json" > /dev/null
  echo "iPhone ($iphone_udid, $(python3 -c '
import json, sys
d = next(d for d in json.load(open(sys.argv[1]))["result"]["devices"] if d["hardwareProperties"]["udid"] == sys.argv[2])
print(d["deviceProperties"]["name"] + ", iOS " + d["deviceProperties"]["osVersionNumber"])' "$dir/devices.json" "$iphone_udid")):"
  # A release build: a debug or profile one asks to find devices on the
  # local network at its first launch, for Flutter's tools, and that prompt
  # takes the touches meant for the app. A release build serves too, since
  # slate connect launches it with a token.
  (cd "$example" && "$flutter" build ios --release > "$dir/build.log" 2>&1) || fail "flutter build ios --release: $dir/build.log"
  xcrun devicectl device uninstall app --device "$iphone_udid" "$bundle" > /dev/null 2>&1 || true
  xcrun devicectl device install app --device "$iphone_udid" "$example/build/ios/iphoneos/Runner.app" > "$dir/install.log" 2>&1 \
    || fail "installing the example: $dir/install.log"

  # Taps, long presses and swipes, on a fresh launch.
  "$slate" connect --ios "$bundle" --udid "$iphone_udid" --as iphone > /dev/null
  os_taps iphone

  # The notification prompt, which only the OS's screen has, read through
  # the phone's accessibility daemon. The app says Permission: granted only
  # when iOS answers that it was allowed.
  os_dialog iphone

  # Back: a tap like a finger opens the details page, and Back, a swipe in
  # from the left edge, goes back from it.
  steps iphone details '[{"click": {"node": "details", "os": true}}, {"until": {"select": "#details-page"}}, {"wait": 1000}]'
  has_node iphone details-page || fail "a tap like a finger on #details didn't open the details page"
  echo "  a tap like a finger on #details: the details page shows"
  steps iphone back '["back", {"wait": 1000}]'
  ! has_node iphone details-page || fail "back left the details page up"
  has_node iphone add || fail "back didn't come back to the example screen"
  echo "  back: the details page is gone"

  # Home: the home screen takes the app's place, and iOS suspends the app,
  # which still runs but no longer answers.
  answers || fail "the app doesn't answer before home"
  steps iphone home '["home", {"wait": 3000}]'
  ! answers || fail "the app still answers after home, so it's still in front"
  pid="$(connection app_pid)"
  grep -q "^$pid " <<< "$(xcrun devicectl device info processes --device "$iphone_udid" 2> /dev/null)" \
    || fail "the app isn't running after home: it went, rather than to the background"
  echo "  home: the app went to the background (process $pid runs, suspended)"
  "$slate" disconnect --as iphone > /dev/null
fi

echo "ok: $out"
