#!/usr/bin/env bash
# Proves `slate pick` on the hello example without touching the Mac's own
# pointer or keyboard: it launches hello shown under `slate pick`, plays
# pointer moves and clicks into the window through Slate's in-app event
# injection (`slate act`, as `slate drive` plays them), and for each of
# several controls checks:
#
#   - outline: the overlay's #slate-pick-outline sits on the control's frame
#     (2 points out on each side) and is labeled with its selector;
#   - text: #slate-pick-selector, -about and -states say the selector, the
#     role and label with "unique", and the states, and #slate-pick-hint no
#     longer says the last control was copied;
#   - shot: a shot of the window, with the overlay drawn over it, saved as
#     <id>.png;
#   - copied: a click puts the selector on the clipboard, the hint says
#     "Copied …", and the click never reaches the app (the control's label
#     and state stay as they were).
#
# Then an option-click on the button reaches the app (its count goes up and
# the clipboard keeps the last selector), and closing the window quits the
# app, ends `slate pick` and drops its connection.
#
# Each check writes one line to <out>/results.tsv: item, control, pass|fail,
# what it saw. Exits 1 when any check fails. It overwrites the clipboard.
#
#   scripts/prove-pick.sh [out-dir]
#
# The default out-dir is target/slate-proof/pick.
set -uo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/target/slate-proof/pick}"
rm -rf "$out"
mkdir -p "$out"
out="$(cd "$out" && pwd)"
results="$out/results.tsv"
: > "$results"
export SLATE_HOME="$out/home"
failed=0

record() {
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >> "$results"
  printf '  %-4s %-8s %-10s %s\n' "$3" "$1" "$2" "$4"
  [ "$3" = pass ] || failed=1
}

echo "building hello (debug, render) and slate"
(cd "$root" && cargo build -q -p slate --example hello --features render && cargo build -q -p slate-cli) || exit 1
slate="$root/target/debug/slate"
hello="$root/target/debug/examples/hello"

"$slate" pick -- "$hello" > "$out/pick.log" 2>&1 &
pick=$!
for _ in $(seq 1 60); do
  "$slate" tree --out "$out/start.json" > /dev/null 2>&1 && break
  sleep 0.5
done
[ -s "$out/start.json" ] || { echo "slate pick never answered:"; cat "$out/pick.log"; kill "$pick"; exit 1; }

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

# A field of a node, read from its JSON on stdin: frame, label, checked...
field() {
  python3 -c 'import json,sys; n=json.load(sys.stdin); v=n.get(sys.argv[1]) if n else None; print(json.dumps(v) if isinstance(v,(dict,list)) else ("" if v is None else v))' "$1"
}

act() {
  "$slate" act "$1" > /dev/null || record act "$2" fail "slate act $1 failed"
  sleep 0.6
}

hint_idle="Click copies the selector · ⌥-click uses the app"

# id, expected selector, expected about, expected states
check() {
  local id="$1" selector="$2" about="$3" states="$4"
  local target frame x y before after
  target="$(node "$out/start.json" "$id")"
  frame="$(echo "$target" | field frame)"
  before="$(echo "$target" | python3 -c 'import json,sys; n=json.load(sys.stdin); print(n.get("label"), n.get("checked"), n.get("value"))')"
  read -r x y < <(echo "$frame" | python3 -c 'import json,sys; f=json.load(sys.stdin); print(f["x"]+f["width"]/2, f["y"]+f["height"]/2)')

  act "{\"move\": {\"x\": $x, \"y\": $y}}" "$id"
  "$slate" tree --out "$out/$id.json" > /dev/null
  # The frame as this tree has it: the clock's text moves Pop out.
  frame="$(node "$out/$id.json" "$id" | field frame)"
  local outline want_outline
  outline="$(node "$out/$id.json" slate-pick-outline)"
  want_outline="$(echo "$frame" | python3 -c 'import json,sys; f=json.load(sys.stdin); print(json.dumps({"x": f["x"]-2, "y": f["y"]-2, "width": f["width"]+4, "height": f["height"]+4}))')"
  local got_outline
  got_outline="$(echo "$outline" | field frame)"
  if [ "$got_outline" = "$want_outline" ] && [ "$(echo "$outline" | field label)" = "$selector" ]; then
    record outline "$id" pass "outline $got_outline on $frame, labeled $selector"
  else
    record outline "$id" fail "outline $got_outline labeled $(echo "$outline" | field label); wanted $want_outline labeled $selector"
  fi

  local got_selector got_about got_states got_hint
  got_selector="$(node "$out/$id.json" slate-pick-selector | field label)"
  got_about="$(node "$out/$id.json" slate-pick-about | field label)"
  got_states="$(node "$out/$id.json" slate-pick-states | field label)"
  got_hint="$(node "$out/$id.json" slate-pick-hint | field label)"
  # The last control's "Copied …" is gone once the pointer leaves it.
  if [ "$got_selector" = "$selector" ] && [ "$got_about" = "$about" ] && [ "$got_states" = "$states" ] \
    && [ "$got_hint" = "$hint_idle" ]; then
    record text "$id" pass "$got_selector | $got_about | $got_states | $got_hint"
  else
    record text "$id" fail "$got_selector | $got_about | $got_states | $got_hint; wanted $selector | $about | $states | $hint_idle"
  fi

  if "$slate" shot --out "$out/$id.png" > /dev/null; then
    record shot "$id" pass "$id.png"
  else
    record shot "$id" fail "slate shot failed"
  fi

  printf 'not picked yet' | pbcopy
  act "{\"click\": {\"x\": $x, \"y\": $y}}" "$id"
  "$slate" tree --out "$out/$id-clicked.json" > /dev/null
  local clip hint
  clip="$(pbpaste)"
  hint="$(node "$out/$id-clicked.json" slate-pick-hint | field label)"
  after="$(node "$out/$id-clicked.json" "$id" | python3 -c 'import json,sys; n=json.load(sys.stdin); print(n.get("label"), n.get("checked"), n.get("value"))')"
  if [ "$clip" = "$selector" ] && [ "$hint" = "Copied $selector" ] && [ "$after" = "$before" ]; then
    record copied "$id" pass "clipboard $clip; hint \"$hint\"; the app kept $after"
  else
    record copied "$id" fail "clipboard $clip; hint \"$hint\"; app before $before after $after"
  fi
}

echo "picking on hello"
check clicker "#clicker" 'Button "Clicked 0 times" · unique' "enabled"
check remember "#remember" 'CheckBox "Remember me" · unique' "enabled, not checked"
check volume "#volume" 'Slider "Volume" · unique' 'enabled, value "50"'
check row-3 "#row-3" 'ListItem "Row 3" · unique' "enabled, not selected"
check message "#message" 'TextInput "Message" · unique' "enabled"
check popout "#popout" 'Button "Pop out" · unique' "enabled"

# An option-click reaches the app and copies nothing.
clicker="$(node "$out/start.json" clicker | field frame | python3 -c 'import json,sys; f=json.load(sys.stdin); print(f["x"]+f["width"]/2, f["y"]+f["height"]/2)')"
read -r x y <<< "$clicker"
act "{\"click\": {\"x\": $x, \"y\": $y, \"modifiers\": \"alt\"}}" clicker
"$slate" tree --out "$out/option-click.json" > /dev/null
label="$(node "$out/option-click.json" clicker | field label)"
clip="$(pbpaste)"
if [ "$label" = "Clicked 1 times" ] && [ "$clip" = "#popout" ]; then
  record option "clicker" pass "the app counted it ($label); the clipboard kept $clip"
else
  record option "clicker" fail "label $label, clipboard $clip"
fi

# Closing the window quits the app and ends slate pick.
"$slate" act '{"close_window": {}}' > /dev/null 2>&1
for _ in $(seq 1 20); do
  kill -0 "$pick" 2> /dev/null || break
  sleep 0.5
done
if kill -0 "$pick" 2> /dev/null; then
  record quit hello fail "slate pick still running after the window closed"
  kill "$pick"
else
  wait "$pick"
  status=$?
  if [ "$status" = 0 ] && [ ! -e "$SLATE_HOME/connections/app.json" ]; then
    record quit hello pass "the app quit, slate pick exited 0 and dropped its connection"
  else
    record quit hello fail "slate pick exited $status; connection file $(ls "$SLATE_HOME/connections" 2> /dev/null)"
  fi
fi
cp "$out/pick.log" "$out/pick-output.txt"

echo
echo "results: $results"
exit "$failed"
