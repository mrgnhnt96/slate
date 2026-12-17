#!/usr/bin/env bash
# Proves `slate pick --to` and `slate record --to` on the slate_flutter
# example running on an iOS simulator. Every touch is a real one from the
# simulator's OS (`idb ui tap`, `idb ui text`), never one played inside the
# app, so the app's overlay sees what a person's finger would do.
#
# It checks that
#   - pick: a touch on #add shows its selector on the overlay's card, and
#     lifting the finger prints and copies #add, while the count stays at 0
#     (the overlay keeps the touch from the app); Done ends `slate pick`;
#   - line: each line `slate record` writes, in turn, against the line that
#     touch should make: two taps on Add, a long press on Hold, typing a
#     name, and Check then a touch on the count;
#   - app: the app got the recorded touches (its count says 2, its hold
#     button says it was held once) and not the check's (the count stays 2);
#   - hint: the overlay's card says the line last recorded;
#   - done: Done on the overlay ends `slate record`, which exits 0, and the
#     overlay is gone from the app;
#   - replay: on the app launched afresh, `slate drive --to` plays the
#     recorded file and the test passes.
#
# Each check writes one line to <out>/results.tsv: item, what,
# pass|fail|skip, what it saw. Exits 1 when any check fails. The recorded
# file is <out>/recorded.slate, the replay's run folder <out>/replay, and
# the overlay mid-recording <out>/overlay.png.
#
#   scripts/prove-flutter-record.sh [--simulator UDID] [out-dir]
#
# With no --simulator it uses the only booted simulator. It builds the
# example with `flutter` (or $FLUTTER) and slate with cargo; idb comes from
# PATH (brew install facebook/fb/idb-companion && pipx install fb-idb).
# Connections are kept in <out>/home, not ~/.slate. The Mac's clipboard is
# put back after the pick.
set -uo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
device=""
if [ "${1:-}" = --simulator ]; then
  device="$2"
  shift 2
fi
out="${1:-$root/target/slate-proof/flutter-record}"
rm -rf "$out"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
results="$out/results.tsv"
: > "$results"
export SLATE_HOME="$out/home"
flutter="${FLUTTER:-flutter}"
example="$root/packages/slate_flutter/example"
bundle=dev.slate.slateFlutterExample
failed=0
picking=""
recording=""
clipboard="$(pbpaste)"
# A slate left watching the app stops with the script, and the clipboard
# the pick overwrote comes back.
trap 'kill $picking $recording 2> /dev/null; printf "%s" "$clipboard" | pbcopy' EXIT

record() {
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >> "$results"
  printf '  %-6s %-14s %-4s %s\n' "$1" "$2" "$3" "$4"
  [ "$3" = pass ] || [ "$3" = skip ] || failed=1
}

fail() {
  echo "FAIL: $*" >&2
  exit 1
}

command -v idb > /dev/null || fail "idb isn't installed; brew install facebook/fb/idb-companion && pipx install fb-idb"
if [ -z "$device" ]; then
  device="$(xcrun simctl list devices booted -j | python3 -c '
import json, sys
booted = [d["udid"] for ds in json.load(sys.stdin)["devices"].values() for d in ds if d["state"] == "Booted"]
print(booted[0] if len(booted) == 1 else "")')"
  [ -n "$device" ] || fail "boot exactly one simulator, or pass --simulator UDID"
fi

# A companion idb remembers for this simulator from before it was restarted
# answers nothing: forget it, and idb starts a new one.
if ! idb describe --udid "$device" > /dev/null 2>&1; then
  idb disconnect "$device" > /dev/null 2>&1 || true
  idb describe --udid "$device" > /dev/null 2>&1 || fail "idb can't reach the simulator $device"
fi

echo "building slate and the example (debug, simulator)"
(cd "$root" && cargo build -q -p slate-cli) || exit 1
slate="$root/target/debug/slate"
(cd "$example" && "$flutter" build ios --simulator --debug > "$out/build.log" 2>&1) \
  || fail "flutter build ios --simulator --debug: $out/build.log"
xcrun simctl uninstall "$device" "$bundle" > /dev/null 2>&1 || true
xcrun simctl install "$device" "$example/build/ios/iphonesimulator/Runner.app" || fail "installing the example"

# Launches the example afresh, connected as `simulator`.
launch() {
  "$slate" disconnect --as simulator > /dev/null 2>&1 || true
  xcrun simctl terminate "$device" "$bundle" > /dev/null 2>&1 || true
  "$slate" connect --simulator "$bundle" --device "$device" --as simulator > "$out/connect.log" 2>&1 \
    || fail "slate connect: $(tail -3 "$out/connect.log")"
}

# A node of the app's tree now, by id, as JSON ("null" when it has none).
node() {
  "$slate" tree --to simulator --out "$out/now.json" > /dev/null || fail "slate tree --to simulator"
  python3 - "$out/now.json" "$1" <<'EOF'
import json, sys
def walk(nodes):
    for n in nodes:
        if n.get("id") == sys.argv[2]:
            return n
        found = walk(n.get("children", []))
        if found:
            return found
print(json.dumps(walk(json.load(open(sys.argv[1]))["nodes"])))
EOF
}

field() {
  python3 -c 'import json,sys; n=json.load(sys.stdin); v=n.get(sys.argv[1]) if n else None; print("" if v is None else v)' "$1"
}

# The middle of a node on the screen, in points, as "x y".
middle() {
  node "$1" | python3 -c 'import json,sys; n=json.load(sys.stdin); f=n["frame"]; print(round(f["x"]+f["width"]/2), round(f["y"]+f["height"]/2))'
}

# A finger on a node's middle, from the simulator's OS: a tap, or held for
# $2 seconds.
touch() {
  local x y
  read -r x y < <(middle "$1") || fail "no #$1 to touch"
  if [ -n "${2:-}" ]; then
    idb ui tap --api hid --udid "$device" --duration "$2" "$x" "$y" || fail "idb ui tap on #$1"
  else
    idb ui tap --api hid --udid "$device" "$x" "$y" || fail "idb ui tap on #$1"
  fi
  sleep 0.8
}

# Waits up to 20 s for the overlay to be up (1) or gone (0).
overlay_is() {
  for _ in $(seq 1 40); do
    if [ "$1" = 1 ] && [ "$(node slate-pick-overlay)" != null ]; then return 0; fi
    if [ "$1" = 0 ] && [ "$(node slate-pick-overlay)" = null ]; then return 0; fi
    sleep 0.5
  done
  return 1
}

# Waits up to 20 s for a background slate to exit; its status, or 124.
finished() {
  for _ in $(seq 1 40); do
    if ! kill -0 "$1" 2> /dev/null; then
      wait "$1"
      return $?
    fi
    sleep 0.5
  done
  kill "$1" 2> /dev/null
  return 124
}

echo "iOS simulator $device"
launch

echo "pick"
"$slate" pick --to simulator > "$out/pick.log" 2>&1 &
picking=$!
overlay_is 1 || fail "slate pick put no overlay up: $(cat "$out/pick.log")"
read -r x y < <(middle add)
idb ui tap --api hid --udid "$device" --duration 0.4 "$x" "$y" || fail "idb ui tap on #add"
sleep 0.8
shown="$(node slate-pick-selector | field label)"
picked="$(tail -1 "$out/pick.log")"
copied="$(pbpaste)"
if [ "$shown" = "#add" ] && [ "$picked" = "#add" ] && [ "$copied" = "#add" ]; then
  record pick selector pass "the card shows #add; slate pick printed and copied $picked"
else
  record pick selector fail "the card shows '$shown', slate pick printed '$picked', the clipboard has '$copied'"
fi
count="$(node count | field label)"
[ "$count" = "Count: 0" ] && record pick app pass "the app never got the pick's touch: $count" \
  || record pick app fail "the count says $count after a pick"
touch slate-pick-done
finished "$picking"
status=$?
[ "$status" = 0 ] && overlay_is 0 && record pick done pass "Done ended slate pick (exit 0) and took the overlay down" \
  || record pick done fail "slate pick exit $status; $(tail -2 "$out/pick.log")"

echo "record"
file="$out/recorded.slate"
"$slate" record "$file" --to simulator > "$out/record.log" 2>&1 &
recording=$!
overlay_is 1 || fail "slate record put no overlay up: $(cat "$out/record.log")"
touch add
touch add
touch hold 1.2
touch name
idb ui text --udid "$device" "Ada" || fail "idb ui text"
sleep 0.8
touch slate-pick-check
touch count
"$slate" shot --to simulator --out "$out/overlay.png" > /dev/null || true
hint="$(node slate-pick-hint | field label)"
[ "$hint" = 'Recorded: expect #count shows "Count: 2"' ] && record record hint pass "the card says $hint" \
  || record record hint fail "the card says '$hint'"
count="$(node count | field label)"
held="$(node hold | field label)"
name="$(node name | field value)"
if [ "$count" = "Count: 2" ] && [ "$held" = "Held 1 times" ] && [ "$name" = "Ada" ]; then
  record record app pass "the app got the touches and typing: $count, $held, name '$name'"
else
  record record app fail "the app shows $count, $held, name '$name'"
fi
touch slate-pick-done
finished "$recording"
status=$?
[ "$status" = 0 ] && overlay_is 0 && record record done pass "Done ended slate record (exit 0): $(tail -1 "$out/record.log")" \
  || record record done fail "slate record exit $status; $(tail -2 "$out/record.log")"

python3 - "$file" > "$out/lines.txt" <<'EOF'
import sys
text = open(sys.argv[1]).read()
body = text[text.index("{") + 1 : text.rindex("}")]
print("\n".join(line.strip() for line in body.splitlines() if line.strip()))
EOF
expected=(
  "wait for #add"
  "tap #add"
  "tap #add"
  "long press #hold"
  'type "Ada" into #name'
  'expect #count shows "Count: 2"'
)
i=0
while IFS= read -r line; do
  want="${expected[$i]:-}"
  [ "$line" = "$want" ] && record line "$((i + 1))" pass "$line" || record line "$((i + 1))" fail "got '$line', want '$want'"
  i=$((i + 1))
done < "$out/lines.txt"
[ "$i" = "${#expected[@]}" ] || record line count fail "$i lines, want ${#expected[@]}"

echo "replay"
launch
if "$slate" drive --to simulator --steps "$file" --out "$out/replay" > "$out/replay.log" 2>&1; then
  record replay drive pass "slate drive --to simulator played recorded.slate on a fresh launch: $(grep -m1 -i 'pass' "$out/replay.log" || tail -1 "$out/replay.log")"
else
  record replay drive fail "$(tail -5 "$out/replay.log" | tr '\n' ' ')"
fi
"$slate" disconnect --as simulator > /dev/null 2>&1 || true

echo "results: $results"
exit "$failed"
