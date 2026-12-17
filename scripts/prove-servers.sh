#!/usr/bin/env bash
# Proves slate drives apps through their own servers: the slate_flutter
# example on an Android phone or emulator and an iOS simulator (debug and
# release builds; the simulator's release app comes from
# scripts/ios-sim-release.sh, as Flutter builds none), and the GPUI hello
# example built for release on this Mac.
#
# For each app it checks that
#   - a release build launched normally opens no port and prints nothing
#     (a debug one serves and prints its line); on the simulator, also with
#     SLATE_PORT and no token, and with a malformed token it prints why;
#   - launched by `slate connect` with a token, slate reads the tree, presses,
#     long-presses, focuses and types, scrolls and shoots by node;
#   - a wrong token and no token get 401;
#   - a .slate test file passes through `slate drive --to` (waits and
#     expects included, and a drag in stages shot mid-drag).
#
#   scripts/prove-servers.sh [--android SERIAL] [--simulator UDID] [--mac] [--out DIR]
#
# With none of --android, --simulator and --mac it does all three, on the
# only adb device and the booted simulator. It builds the example with
# `flutter` (or $FLUTTER) and slate with cargo; adb comes from PATH or
# $ANDROID_HOME. Connections are kept in DIR/slate-home, not ~/.slate.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/target/slate-proof/servers"
serial="" device="" android=0 simulator=0 mac=0
while [ $# -gt 0 ]; do
  case "$1" in
    --android) android=1 serial="${2:-}"; shift ;;
    --simulator) simulator=1 device="${2:-}"; shift ;;
    --mac) mac=1 ;;
    --out) out="$2"; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
if [ $((android + simulator + mac)) = 0 ]; then
  android=1 simulator=1 mac=1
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
tests="$example/example.slate"

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

# A field of the node with this id in a saved tree, or "missing".
field() {
  python3 - "$1" "$2" "$3" <<'EOF'
import json, sys
path, wanted, key = sys.argv[1:]
def walk(node):
    yield node
    for child in node.get("children", []):
        yield from walk(child)
for root in json.load(open(path))["nodes"]:
    for node in walk(root):
        if node.get("id") == wanted:
            print(node.get(key, False))
            sys.exit()
print("missing")
EOF
}

expect_field() {
  local tree="$1" id="$2" key="$3" wanted="$4" got
  got="$(field "$tree" "$id" "$key")"
  [ "$got" = "$wanted" ] || fail "$tree: $id's $key is $got, not $wanted"
  echo "  $id $key: $got"
}

connection_field() {
  python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]])' "$SLATE_HOME/connections/$1.json" "$2"
}

port_of() {
  connection_field "$1" port
}

# The build mode a connection's app reports in GET /info.
mode_of() {
  curl -s -m 5 -H "Authorization: Bearer $(connection_field "$1" token)" "http://127.0.0.1:$(port_of "$1")/info" \
    | python3 -c 'import json, sys; print(json.load(sys.stdin)["mode"])'
}

# Launches the simulator app with SIMCTL_CHILD_ variables and prints the
# ports its process listens on, none when it doesn't serve.
simulator_listens() {
  local pid
  pid="$(env "$@" xcrun simctl launch --terminate-running-process "$device" "$bundle" | awk '{ print $NF }')"
  sleep 3
  kill -0 "$pid" 2> /dev/null || fail "the app quit on its own (launched with ${*:-no variables})"
  lsof -nP -a -p "$pid" -iTCP -sTCP:LISTEN 2> /dev/null || true
}

# Requests with a token slate never made, and with none, get 401.
refused() {
  local port="$1" code header
  for header in "Authorization: Bearer $(openssl rand -hex 32)" "Authorization: Bearer short" "X-No-Token: 1"; do
    code="$(curl -s -m 5 -o /dev/null -w '%{http_code}' -H "$header" "http://127.0.0.1:$port/tree")"
    [ "$code" = 401 ] || fail "GET /tree with ${header%%:*} ${header#*: Bearer } answered $code, not 401"
  done
  echo "  a wrong token, a malformed one and none: 401"
}

# The steps file, then single acts by node on a fresh launch (`connect`
# again): the steps leave the name field focused, and on a phone the
# keyboard then leaves the list too short to scroll a row out of view.
# Long press is an act here, not a step in example.slate: a steps file's
# long press sends a duration, which the Flutter server doesn't take yet.
drive_flutter() {
  local name="$1" dir="$2"
  shift 2
  "$slate" drive --to "$name" --steps "$tests" --out "$dir/drive"
  [ -s "$dir/drive/drag in stages, checked and shot mid-drag/mid-drag.png" ] || fail "$dir/drive has no mid-drag shot"
  "$slate" connect "$@" --as "$name" > /dev/null
  "$slate" tree --to "$name" --out "$dir/start.json" > /dev/null
  expect_field "$dir/start.json" row-0 hidden False
  "$slate" act --to "$name" '{"press": {"select": "button \"Add\""}}' > /dev/null
  "$slate" act --to "$name" '{"long_press": "hold"}' > /dev/null
  "$slate" act --to "$name" '{"scroll": {"node": "list", "direction": "down"}}' > /dev/null
  sleep 1 # the scroll animates past the act's frame
  "$slate" act --to "$name" '{"focus": "name"}' > /dev/null
  "$slate" act --to "$name" '{"type": "Ada Lovelace"}' > /dev/null
  "$slate" tree --to "$name" --out "$dir/after.json" > /dev/null
  expect_field "$dir/after.json" count label "Count: 1"
  expect_field "$dir/after.json" hold label "Held 1 times"
  expect_field "$dir/after.json" name value "Ada Lovelace"
  case "$(field "$dir/after.json" row-0 hidden)" in
    True | missing) echo "  row-0 scrolled out of view" ;;
    *) fail "$dir/after.json: row-0 is still in view after scrolling the list" ;;
  esac
  "$slate" shot --to "$name" --out "$dir/shot.png" > /dev/null
  file "$dir/shot.png" | grep -q 'PNG image data' || fail "$dir/shot.png isn't a PNG"
  echo "  shot: $dir/shot.png"
  refused "$(port_of "$name")"
}

echo "building slate"
cargo build --quiet --release -p slate-cli

if [ "$android" = 1 ]; then
  [ -n "$serial" ] || serial="$(adb devices | awk 'NR > 1 && $2 == "device" { print $1 }' | head -1)"
  [ -n "$serial" ] || fail "no Android device; start one or pass --android SERIAL"
  export ANDROID_SERIAL="$serial"
  for mode in debug release; do
    dir="$out/android-$mode"
    rm -rf "$dir" && mkdir -p "$dir"
    echo "android $mode ($serial):"
    (cd "$example" && "$flutter" build apk --"$mode" > "$dir/build.log" 2>&1) || fail "flutter build apk --$mode: $dir/build.log"
    adb install -r "$example/build/app/outputs/flutter-apk/app-$mode.apk" > /dev/null

    # Launched the way a person would: the launcher activity, no extra.
    adb logcat -c
    adb shell am start -S -W -n "$package/.MainActivity" > /dev/null
    sleep 3
    [ -n "$(adb shell pidof "$package")" ] || fail "the app didn't start"
    sockets="$(adb shell cat /proc/net/unix | grep -c "@slate_$package" || true)"
    lines="$(adb logcat -d | grep -c 'slate: ' || true)"
    if [ "$mode" = release ]; then
      [ "$sockets" = 0 ] || fail "a release build launched without a token opened @slate_$package"
      [ "$lines" = 0 ] || fail "a release build launched without a token printed a slate line"
      echo "  launched normally: no socket, no slate line"
    else
      [ "$sockets" != 0 ] || fail "a debug build launched without a token isn't serving"
      echo "  launched normally: serving, as debug builds do"
    fi

    "$slate" connect --android "$package" --serial "$serial" --as "android-$mode"
    drive_flutter "android-$mode" "$dir" --android "$package" --serial "$serial"
    "$slate" disconnect --as "android-$mode"
  done
fi

if [ "$simulator" = 1 ]; then
  [ -n "$device" ] || device=booted
  dir="$out/simulator-debug"
  rm -rf "$dir" && mkdir -p "$dir"
  echo "iOS simulator debug ($device):"
  (cd "$example" && "$flutter" build ios --simulator --debug > "$dir/build.log" 2>&1) || fail "flutter build ios --simulator: $dir/build.log"
  xcrun simctl install "$device" "$example/build/ios/iphonesimulator/Runner.app"
  "$slate" connect --simulator "$bundle" --device "$device" --as simulator
  drive_flutter simulator "$dir" --simulator "$bundle" --device "$device"
  "$slate" disconnect --as simulator

  # Flutter builds no release app for the simulator; this script converts
  # the iPhone one. A release build logs `print` to the unified log only.
  dir="$out/simulator-release"
  rm -rf "$dir" && mkdir -p "$dir"
  echo "iOS simulator release ($device):"
  "$root/scripts/ios-sim-release.sh" --simulator "$device" > "$dir/build.log" 2>&1 \
    || fail "scripts/ios-sim-release.sh: $dir/build.log"
  since="$(date '+%Y-%m-%d %H:%M:%S')"
  listening="$(simulator_listens)"
  [ -z "$listening" ] || fail "a release build launched without a token listens: $listening"
  listening="$(simulator_listens SIMCTL_CHILD_SLATE_PORT=7600)"
  [ -z "$listening" ] || fail "a release build launched with SLATE_PORT and no token listens: $listening"
  listening="$(simulator_listens SIMCTL_CHILD_SLATE_TOKEN=short SIMCTL_CHILD_SLATE_PORT=7600)"
  [ -z "$listening" ] || fail "a release build launched with a malformed token listens: $listening"
  sleep 1
  xcrun simctl spawn "$device" log show --start "$since" --style compact \
    --predicate 'process == "Runner" AND eventMessage CONTAINS "slate: "' > "$dir/launches.log"
  lines="$(grep -c 'slate: ' "$dir/launches.log" || true)"
  grep -q 'slate: not serving: SLATE_TOKEN must be' "$dir/launches.log" && [ "$lines" = 1 ] \
    || fail "the launches without a token printed a slate line, or the malformed token didn't say why: $dir/launches.log"
  echo "  launched normally, and with SLATE_PORT only: no port, no slate line"
  echo "  a malformed token: no port, and $(sed -n 's/.*\(slate: .*\)/\1/p' "$dir/launches.log")"

  "$slate" connect --simulator "$bundle" --device "$device" --as simulator-release
  [ "$(mode_of simulator-release)" = release ] || fail "GET /info doesn't say release"
  echo "  GET /info: mode release"
  drive_flutter simulator-release "$dir" --simulator "$bundle" --device "$device"
  "$slate" disconnect --as simulator-release
fi

if [ "$mac" = 1 ]; then
  dir="$out/mac-release"
  rm -rf "$dir" && mkdir -p "$dir"
  echo "GPUI hello, release:"
  cargo build --quiet --release -p slate --example hello
  hello="$root/target/release/examples/hello"

  # Launched without a token: hidden, but no port and no slate line.
  SLATE=1 "$hello" > "$dir/normal.log" 2>&1 &
  pid=$!
  sleep 3
  kill -0 "$pid" 2> /dev/null || fail "hello quit on its own: $dir/normal.log"
  listening="$(lsof -nP -a -p "$pid" -iTCP -sTCP:LISTEN 2> /dev/null || true)"
  kill "$pid" && wait "$pid" 2> /dev/null || true
  [ -z "$listening" ] || fail "a release build launched without a token listens: $listening"
  ! grep -q 'slate: ' "$dir/normal.log" || fail "a release build launched without a token printed a slate line"
  echo "  launched normally: no port, no slate line"

  "$slate" connect --mac --size 800x500 --as mac -- "$hello"
  "$slate" tree --to mac --out "$dir/start.json" > /dev/null
  expect_field "$dir/start.json" row-20 clipped True
  "$slate" act --to mac '{"press": {"select": "#clicker"}}' > /dev/null
  "$slate" act --to mac '{"focus": "message"}' > /dev/null
  "$slate" act --to mac '{"type": "Typed over the server"}' > /dev/null
  "$slate" act --to mac '{"scroll": {"until": "row-20"}}' > /dev/null
  "$slate" tree --to mac --out "$dir/after.json" > /dev/null
  expect_field "$dir/after.json" clicker label "Clicked 1 times"
  expect_field "$dir/after.json" message value "Typed over the server"
  expect_field "$dir/after.json" row-20 clipped False
  "$slate" shot --to mac --out "$dir/shot.png" > /dev/null
  file "$dir/shot.png" | grep -q 'PNG image data' || fail "$dir/shot.png isn't a PNG"
  echo "  shot: $dir/shot.png"
  refused "$(port_of mac)"
  "$slate" disconnect --as mac

  # Each .slate file on a fresh launch, as its tests expect.
  for file in nodes actions checks; do
    "$slate" connect --mac --size 800x500 --as mac -- "$hello" > /dev/null
    "$slate" drive --to mac --steps "crates/slate/examples/hello.$file.slate" --out "$dir/$file"
    "$slate" disconnect --as mac > /dev/null
  done
fi

echo "ok: $out"
