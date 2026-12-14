#!/usr/bin/env bash
# Proves slate drives apps through their own servers: the slate_flutter
# example on an Android phone or emulator (debug and release builds) and an
# iOS simulator (debug: Flutter builds no release apps for the simulator),
# and the GPUI hello example built for release on this Mac.
#
# For each app it checks that
#   - a release build launched normally opens no port and prints nothing
#     (a debug one serves and prints its line);
#   - launched by `slate connect` with a token, slate reads the tree, presses,
#     long-presses, focuses and types, scrolls and shoots by node;
#   - a wrong token and no token get 401;
#   - a .slate test file passes through `slate drive --to` (waits and
#     expects included).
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

port_of() {
  python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["port"])' "$SLATE_HOME/connections/$1.json"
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
# Long press and scroll are acts here, not steps in example.slate: a
# steps file's long press sends a duration and its scroll isn't the node
# form, and the Flutter server takes neither yet.
drive_flutter() {
  local name="$1" dir="$2"
  shift 2
  "$slate" drive --to "$name" --steps "$tests" --out "$dir/drive"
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
  # --port 7528: the app reads SLATE_PORT through Dart's Platform.environment,
  # which is empty on iOS, so it always serves on the first free port from
  # 7528, never on the free port slate picks.
  "$slate" connect --simulator "$bundle" --device "$device" --port 7528 --as simulator
  drive_flutter simulator "$dir" --simulator "$bundle" --device "$device" --port 7528
  "$slate" disconnect --as simulator
  echo "  (release: Flutter builds no release apps for the simulator; see docs/protocol.md#limits)"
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
