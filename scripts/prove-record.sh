#!/usr/bin/env bash
# Proves `slate record` on the hello example without touching the Mac's own
# pointer or keyboard: it launches hello shown under `slate record`, plays a
# session into the window through Slate's in-app event injection (`slate
# act`, as `slate drive` plays them): clicks, typing, a key, a scroll, a drag
# and two option-clicks, and checks:
#
#   - line: each line of the recorded test, in turn, against the line that
#     step should make;
#   - hint: the overlay's #slate-pick-hint says the last line recorded (a
#     skip while the screen is locked: macOS doesn't put the overlay, a
#     pop-up window, on a locked screen, so neither its tree nor its image
#     can be read);
#   - option: an option-click never reaches the app (the button's count
#     stays where it was);
#   - quit: closing the window quits the app and ends `slate record`, which
#     exits 0;
#   - replay: `slate drive` plays the recorded file hidden, launching the app
#     its app block names, and the test passes.
#
# Each check writes one line to <out>/results.tsv: item, what,
# pass|fail|skip, what it saw. Exits 1 when any check fails. The recorded file is
# <out>/recorded.slate; the replay's run folder <out>/replay.
#
#   scripts/prove-record.sh [out-dir]
#
# The default out-dir is target/slate-proof/record.
set -uo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/target/slate-proof/record}"
rm -rf "$out"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
results="$out/results.tsv"
: > "$results"
export SLATE_HOME="$out/home"
failed=0

record() {
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >> "$results"
  printf '  %-6s %-10s %-4s %s\n' "$1" "$2" "$3" "$4"
  [ "$3" = pass ] || [ "$3" = skip ] || failed=1
}

echo "building hello (debug, render) and slate"
(cd "$root" && cargo build -q -p slate --example hello --features render && cargo build -q -p slate-cli) || exit 1
slate="$root/target/debug/slate"
hello="$root/target/debug/examples/hello"
file="$out/recorded.slate"

"$slate" record "$file" --size 800x500 -- "$hello" > "$out/record.log" 2>&1 &
recording=$!
for _ in $(seq 1 60); do
  "$slate" tree --out "$out/start.json" > /dev/null 2>&1 && break
  sleep 0.5
done
[ -s "$out/start.json" ] || { echo "slate record never answered:"; cat "$out/record.log"; kill "$recording"; exit 1; }
# The window's mouse is watched once the app has drawn.
sleep 0.5

# A node of a saved tree by id, as JSON.
node() {
  python3 - "$1" "$2" <<'EOF'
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
  python3 -c 'import json,sys; n=json.load(sys.stdin); v=n.get(sys.argv[1]) if n else None; print(json.dumps(v) if isinstance(v,(dict,list)) else ("" if v is None else v))' "$1"
}

# The middle of a node in the window now, as "x y".
middle() {
  "$slate" tree --out "$out/now.json" > /dev/null
  node "$out/now.json" "$1" | field frame | python3 -c 'import json,sys; f=json.load(sys.stdin); print(f["x"]+f["width"]/2, f["y"]+f["height"]/2)'
}

act() {
  "$slate" act "$1" > /dev/null || record act "$2" fail "slate act $1 failed"
  sleep 0.6
}

# Clicks a node's middle, as a pointer would: the recorder sees only where.
click() {
  local x y
  read -r x y < <(middle "$1")
  act "{\"click\": {\"x\": $x, \"y\": $y${2:+, \"modifiers\": \"$2\"}}}" "$1"
}

echo "recording on hello"
click clicker
click message
act '{"type": "Recorded by Slate"}' typing
click row-3
act '{"key": "j"}' key
read -r x y < <(middle rows)
act "{\"scroll\": {\"x\": $x, \"y\": $y, \"dy\": 120}}" scroll
read -r x y < <(middle chip)
read -r tx ty < <(middle bin-b)
act "{\"drag\": {\"from\": {\"x\": $x, \"y\": $y}, \"to\": {\"x\": $tx, \"y\": $ty}}}" drag
click remember
click remember alt
click clicker alt

# The option-clicks reached no control: the count is still 1.
"$slate" tree --out "$out/recorded.json" > /dev/null
label="$(node "$out/recorded.json" clicker | field label)"
if [ "$label" = "Clicked 1 times" ]; then
  record option clicker pass "the option-click never reached the app: $label"
else
  record option clicker fail "the button says $label after one click and an option-click"
fi
hint="$(node "$out/recorded.json" slate-pick-hint | field label)"
want_hint='Recorded expect #clicker shows "Clicked 1 times"'
if [ "$hint" = "$want_hint" ]; then
  record hint overlay pass "$hint"
elif [ -z "$hint" ] && ioreg -n Root -d1 -a | grep -A1 CGSSessionScreenIsLocked | grep -q '<true/>'; then
  record hint overlay skip "the screen is locked, so the overlay isn't on it to read"
else
  record hint overlay fail "$hint; wanted $want_hint"
fi
"$slate" shot --out "$out/recording.png" > /dev/null || true

# Closing the window quits the app and ends slate record.
"$slate" act '{"close_window": {}}' > /dev/null 2>&1
for _ in $(seq 1 20); do
  kill -0 "$recording" 2> /dev/null || break
  sleep 0.5
done
if kill -0 "$recording" 2> /dev/null; then
  record quit hello fail "slate record still running after the window closed"
  kill "$recording"
else
  wait "$recording"
  status=$?
  if [ "$status" = 0 ]; then
    record quit hello pass "the app quit and slate record exited 0: $(tail -1 "$out/record.log")"
  else
    record quit hello fail "slate record exited $status: $(tail -3 "$out/record.log")"
  fi
fi

# The recorded test, line by line.
want=(
  'wait for #clicker'
  'click #clicker'
  'click #message'
  'type "Recorded by Slate"'
  'click #row-3'
  'press j'
  'scroll #rows by 0, 120'
  'drag #chip to #bin-b'
  'click #remember'
  'expect #remember is checked'
  'expect #clicker shows "Clicked 1 times"'
)
got=()
while IFS= read -r line; do got+=("$line"); done < <(sed -n '/^test /,/^}/p' "$file" | sed '1d;$d' | sed 's/^  //')
count=${#want[@]}
[ ${#got[@]} -gt "$count" ] && count=${#got[@]}
for i in $(seq 0 $((count - 1))); do
  w="${want[$i]:-}"
  g="${got[$i]:-}"
  if [ "$w" = "$g" ]; then
    record line "$((i + 1))" pass "$g"
  else
    record line "$((i + 1))" fail "got \`$g\`, wanted \`$w\`"
  fi
done
app_block="$(sed -n '/^app {/,/^}/p' "$file")"
want_app="$(printf 'app {\n  run "../../debug/examples/hello"\n  size 800x500\n}')"
if [ "$app_block" = "$want_app" ]; then
  record line app pass "$(echo "$app_block" | tr '\n' ' ')"
else
  record line app fail "$(echo "$app_block" | tr '\n' ' '); wanted $(echo "$want_app" | tr '\n' ' ')"
fi

# The recorded file, replayed hidden as written.
if (cd "$out" && "$slate" drive --steps recorded.slate --out replay > "$out/replay.log" 2>&1); then
  record replay recorded pass "$(grep -E 'passed|failed' "$out/replay.log" | tail -1)"
else
  record replay recorded fail "$(tail -5 "$out/replay.log" | tr '\n' ' ')"
fi

echo
echo "results: $results"
exit "$failed"
