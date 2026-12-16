#!/usr/bin/env bash
# Proves Slate end to end on the example app, both ways it can capture:
#   1. the app renders its own window (slate's `render` feature)
#   2. `screencapture -l` (the app built without it)
# and then drives it with crates/slate/examples/hello.steps.json (typing,
# clicks, keys bound in a key context, cmd-k, scroll, resize), checking each
# step changed what the window shows. Then it drives it again by its
# accessibility tree alone with crates/slate/examples/hello.nodes.json (wait
# for a node, focus and type into a text field, press, focus, click a node;
# no points, no fixed waits) and
# checks the tree it saved shows what the steps did, and a third time with
# crates/slate/examples/hello.actions.json (hover, double, right and % clicks,
# long press, unhover, set and clear values, a dropdown, a drag between nodes,
# a file drop and scrolls, all by node), and a fourth with
# crates/slate/examples/hello.checks.json (expect and until on states, text,
# counts and numbers), then crates/slate/examples/hello.checks-miss.json, an
# until that must time out naming the nodes nearest what it waited for.
# Last, the accessibility checks: crates/slate/examples/hello.a11y.slate
# passes on hello as it is, and with each `--break <check>` slate doctor
# accessibility finds that check and nothing else, and the test's
# `check accessibility` step fails.
# While each run goes, it asks System Events for the frontmost app every
# 100 ms and fails if the example ever becomes frontmost (it reports any other
# change, which comes from some other app), and it checks with CGWindowList
# that the window sits below the desktop.
#
#   scripts/prove.sh [out-dir]     (default: target/slate-proof)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:-$root/target/slate-proof}"
mkdir -p "$out"
cd "$root"

frontmost() {
  osascript -e 'tell application "System Events" to tell (first application process whose frontmost is true) to return (name as text) & " " & (unix id as text)'
}

# The example's window layer and whether it's on screen, from CGWindowList.
window_layer() {
  osascript -l JavaScript -e '
    ObjC.import("CoreGraphics");
    const list = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionAll, 0)));
    const own = list.filter(w => w.kCGWindowOwnerName === "hello" && w.kCGWindowBounds.Height > 100);
    own.map(w => `layer=${w.kCGWindowLayer} onscreen=${w.kCGWindowIsOnscreen ? 1 : 0}`).join("\n")'
}

# Runs a slate command (after the name) and checks the example never came to
# the front and its window sat below the desktop.
watched() {
  local name="$1"
  shift
  local log="$out/$name.frontmost.log"
  frontmost > "$log"
  local before
  before="$(head -1 "$log")"
  (
    while true; do
      frontmost >> "$log" 2>/dev/null || true
      sleep 0.1
    done
  ) &
  local watcher=$!
  (
    for _ in $(seq 1 25); do
      window_layer > "$out/$name.layer.log" 2>&1 || true
      grep -q layer= "$out/$name.layer.log" && break
      sleep 0.2
    done
  ) &
  local layer=$!
  "$@"
  wait "$layer"
  kill "$watcher" 2>/dev/null || true
  wait "$watcher" 2>/dev/null || true
  frontmost >> "$log"

  echo "  frontmost before: $before"
  echo "  frontmost seen:   $(sort "$log" | uniq -c | sed 's/^ *//' | paste -sd ',' - | sed 's/,/, /g')"
  echo "  window:           $(tr '\n' ' ' < "$out/$name.layer.log")"
  if grep -q '^hello ' "$log"; then
    echo "FAIL: the example became the frontmost app" >&2
    return 1
  fi
  if [ "$(sort -u "$log" | wc -l | tr -d ' ')" != 1 ]; then
    # Not the example (checked above): another app took focus on its own,
    # such as an app another agent launched without Slate.
    echo "  note: the frontmost app changed during the shot, but never to the example"
  fi
  if ! grep -q 'layer=-2147483624' "$out/$name.layer.log"; then
    echo "FAIL: the window wasn't below the desktop" >&2
    return 1
  fi
}

echo "building"
cargo build --quiet --release -p slate-cli
cargo build --quiet -p slate --example hello
cp target/debug/examples/hello "$out/hello-screencapture"
mkdir -p "$out/render"
cargo build --quiet -p slate --example hello --features render
cp target/debug/examples/hello "$out/render/hello"
mkdir -p "$out/screencapture"
mv "$out/hello-screencapture" "$out/screencapture/hello"

shoot() {
  watched "$1" target/release/slate shoot --out "$out/$1.png" --size 800x500 --wait 1500 -- "$2"
}

echo "render (the app renders its own window):"
shoot render "$out/render/hello"
echo "screencapture (built without the render feature):"
shoot screencapture "$out/screencapture/hello"

drive() {
  local name="$1" app="$2"
  watched "$name" target/release/slate drive --steps crates/slate/examples/hello.steps.json --out "$out/$name" \
    --size 800x500 --wait 1000 -- "$app"
  # The example stops changing on its own before the first step, so each
  # shot differs from the one before only by what the steps between did.
  local previous=start shot
  for shot in typed clicked list palette-and-scroll resized; do
    if cmp -s "$out/$name/$previous.png" "$out/$name/$shot.png"; then
      echo "FAIL: $name/$shot.png looks just like $previous.png, so the steps between them did nothing" >&2
      return 1
    fi
    previous=$shot
  done
}

echo "a view built during render loads before the shot:"
SLATE_HELLO="$out/render/hello" cargo test --quiet -p slate-cli --test shoot -- --ignored

echo "a web view the app hosts is in the rendered shots, and matches screencapture:"
cargo build --quiet -p slate --example web --features render
cp target/debug/examples/web "$out/render/web"
SLATE_WEB="$out/render/web" cargo test --quiet -p slate-cli --test web -- --ignored --test-threads 1

echo "drive, rendered by the app (typing, clicks, keys and focus in the hidden window):"
drive drive "$out/render/hello"
echo "drive, with screencapture:"
drive drive-screencapture "$out/screencapture/hello"

echo "drive by the accessibility tree (nodes only, no points or fixed waits):"
watched drive-nodes target/release/slate drive --steps crates/slate/examples/hello.nodes.json \
  --out "$out/drive-nodes" --size 800x500 --wait 0 -- "$out/render/hello"
# Typing into the field focused by node, two presses on the button, then
# focus moved to the list.
if ! grep -A3 '"id": "message"' "$out/drive-nodes/after.json" | grep -q '"value": "Typed by node"'; then
  echo "FAIL: drive-nodes/after.json doesn't show the text typed into the field" >&2
  exit 1
fi
if ! grep -q '"label": "Clicked 2 times"' "$out/drive-nodes/after.json"; then
  echo "FAIL: drive-nodes/after.json doesn't show the button pressed twice" >&2
  exit 1
fi
if ! grep -A12 '"id": "rows"' "$out/drive-nodes/after.json" | grep -q '"focused": true'; then
  echo "FAIL: drive-nodes/after.json doesn't show the list focused" >&2
  exit 1
fi

echo "drive the node actions (hover, clicks, long press, values, dropdown, drag, file drop, scrolls):"
watched drive-actions target/release/slate drive --steps crates/slate/examples/hello.actions.json \
  --out "$out/drive-actions" --size 800x500 --wait 0 -- "$out/render/hello"
# The steps wait for each label they change, so these check what the last
# ones left: the slider's value set through accessibility, the field's text
# set by typing over it, and the list scrolled back near the top.
if ! grep -A3 '"id": "volume"' "$out/drive-actions/after.json" | grep -q '"value": "80"'; then
  echo "FAIL: drive-actions/after.json doesn't show the volume set to 80" >&2
  exit 1
fi
if ! grep -A3 '"id": "message"' "$out/drive-actions/after.json" | grep -q '"value": "Set by node"'; then
  echo "FAIL: drive-actions/after.json doesn't show the field's text set by node" >&2
  exit 1
fi
echo "drive the checks (expect and until: states, text, counts and numbers):"
watched drive-checks target/release/slate drive --steps crates/slate/examples/hello.checks.json \
  --out "$out/drive-checks" --size 800x500 --wait 0 -- "$out/render/hello"

echo "an until that runs out says what it saw:"
if target/release/slate drive --steps crates/slate/examples/hello.checks-miss.json \
  --out "$out/drive-checks-miss" --size 800x500 --wait 0 -- "$out/render/hello" > "$out/drive-checks-miss.log" 2>&1; then
  echo "FAIL: the until for a node that isn't there didn't fail" >&2
  exit 1
fi
if ! grep -q 'no node is "clickr" after 600 ms; nearest: Button "Clicked 0 times" (id "clicker")' "$out/drive-checks-miss.log"; then
  echo "FAIL: the until's timeout doesn't name the nearest node:" >&2
  cat "$out/drive-checks-miss.log" >&2
  exit 1
fi
echo "the accessibility checks pass on hello as it is:"
target/release/slate drive --steps crates/slate/examples/hello.a11y.slate --out "$out/a11y" \
  --size 800x500 --wait 0 -- "$out/render/hello" > "$out/a11y.log" 2>&1 || {
  cat "$out/a11y.log" >&2
  echo "FAIL: check accessibility failed on hello as it is" >&2
  exit 1
}
target/release/slate doctor accessibility --json --steps crates/slate/examples/hello.a11y.slate \
  -- "$out/render/hello" > "$out/a11y.json" 2> "$out/a11y.doctor.log" || {
  cat "$out/a11y.json" >&2
  echo "FAIL: slate doctor accessibility found something on hello as it is" >&2
  exit 1
}

echo "and catch hello broken for each one:"
for check in label tab order contrast size; do
  if target/release/slate doctor accessibility --json --steps crates/slate/examples/hello.a11y.slate \
    -- "$out/render/hello" --break "$check" > "$out/a11y-$check.json" 2> "$out/a11y-$check.doctor.log"; then
    echo "FAIL: slate doctor accessibility found nothing on hello broken for $check" >&2
    exit 1
  fi
  # Each break gets one check wrong once, so that's all it finds.
  if ! python3 -c 'import json, sys; found = json.load(open(sys.argv[1]))["findings"]; sys.exit(not found or any(f["check"] != sys.argv[2] for f in found))' \
    "$out/a11y-$check.json" "$check"; then
    cat "$out/a11y-$check.json" >&2
    echo "FAIL: hello broken for $check wasn't found by that check alone" >&2
    exit 1
  fi
  # The test plays the step, which fails it on what the doctor found.
  if ! grep -q 'accessibility finding' "$out/a11y-$check.doctor.log"; then
    cat "$out/a11y-$check.doctor.log" >&2
    echo "FAIL: check accessibility didn't fail the test on hello broken for $check" >&2
    exit 1
  fi
  echo "  $check: $(python3 -c 'import json, sys; f = json.load(open(sys.argv[1]))["findings"][0]; print(f["node"] + ", " + f["detail"])' "$out/a11y-$check.json")"
done
echo "ok: $out/render.png, $out/screencapture.png and the shots in $out/drive, $out/drive-screencapture, $out/drive-nodes, $out/drive-actions and $out/drive-checks"
