#!/usr/bin/env bash
# Proves that tests judge what the screen shows (docs/visible-state.md) with
# one suite, crates/slate/examples/visible/visible.slate: every state each app
# reports, checked with `is` after the step that changed it, `shows`,
# `visible` and `hidden`, and `assume` for script values. It plays the @hello
# tests on the hello example built for release with slate's render feature
# and, with --simulator, the @flutter tests on the slate_flutter example on
# that booted iOS simulator.
#
# Then it plays a copy of the @hello tests on hello built with
# HELLO_UNDRAWN_ROW=1, where row 3 is selected in the tree but draws no
# highlight, and checks that the copy fails at `expect #row-3 is selected`,
# naming the node and the state, and nowhere else. It also checks that slate
# check flags an `expect` on a script value, and that the run report lists
# each state change with before and after crops.
#
# Each check writes one line to <out>/results.tsv: item, app, pass|fail, what
# it saw. Exits 1 when any check fails.
#
#   scripts/prove-visible.sh [--simulator UDID] [out-dir]
#
# The default out-dir is target/slate-proof/visible. The simulator must be
# booted; the example is built with `flutter`, or $FLUTTER when set.
set -uo pipefail

simulator=""
while [ $# -gt 0 ]; do
  case "$1" in
    --simulator) simulator="$2"; shift 2 ;;
    *) break ;;
  esac
done

root="$(cd "$(dirname "$0")/.." && pwd)"
here="$root/crates/slate/examples/visible"
out="${1:-$root/target/slate-proof/visible}"
rm -rf "$out"
mkdir -p "$out/logs"
out="$(cd "$out" && pwd)"
slate="$root/target/release/slate"
hello="$root/target/release/examples/hello"
undrawn="$root/target/release/examples/hello-undrawn-row"
results="$out/results.tsv"
: > "$results"
export SLATE_HOME="$out/home"
failed=0

record() {
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >> "$results"
  printf '  %-4s %-48s %-8s %s\n' "$3" "$1" "$2" "$4"
  [ "$3" = pass ] || failed=1
}

# The report's test statuses, "name=status" a line.
statuses() {
  python3 -c 'import json,sys; [print(t["name"]+"="+t["status"]) for t in json.load(open(sys.argv[1]))["tests"]]' "$1/report.json"
}

suite_items() {
  local app="$1" run="$2" want="$3"
  local line test status n=0
  while IFS= read -r line; do
    n=$((n + 1))
    test="${line%=*}"
    status="${line##*=}"
    if [ "$status" = passed ]; then
      record "suite: $test" "$app" pass "passed"
    else
      record "suite: $test" "$app" fail "$status; see $run/report.html"
    fi
  done < <(statuses "$run")
  [ "$n" = "$want" ] && record "every $app test ran" "$app" pass "$n tests" \
    || record "every $app test ran" "$app" fail "$n tests, not $want"
}

# A state change the report lists under a step, with both crops on disk:
# node, state, from, to.
change_item() {
  local app="$1" run="$2" node="$3" state="$4" from="$5" to="$6"
  local saw
  saw="$(python3 - "$run" "$node" "$state" "$from" "$to" <<'EOF'
import json, os, sys
run, node, state, frm, to = sys.argv[1:]
r = json.load(open(os.path.join(run, "report.json")))
for t in r["tests"]:
    for s in t["steps"]:
        for c in s.get("changes", []):
            if c.get("node") != node or c.get("change") != "state":
                continue
            for st in c["states"]:
                if st["state"] == state and str(st["from"]).lower() == frm and str(st["to"]).lower() == to:
                    crops = [c.get("before"), c.get("after")]
                    if all(p and os.path.getsize(os.path.join(run, p)) > 0 for p in crops):
                        print(f'{t["name"]}: step {s["index"]} `{s["step"]}`, both crops saved')
                        sys.exit(0)
EOF
)"
  [ -n "$saw" ] && record "report: $node $state $from → $to" "$app" pass "$saw" \
    || record "report: $node $state $from → $to" "$app" fail "not listed with crops in $run/report.json"
}

# The expects the report marks as checked on the tree alone.
tree_only() {
  python3 -c '
import json,sys
r=json.load(open(sys.argv[1]))
print(sum(1 for t in r["tests"] for s in t["steps"] if s["step"].endswith("→ tree only")))' "$1/report.json"
}

echo "building"
(cd "$root" && cargo build --quiet --release -p slate-cli \
  && HELLO_UNDRAWN_ROW=1 cargo build --quiet --release -p slate --example hello --features render \
  && cp "$hello" "$undrawn" \
  && cargo build --quiet --release -p slate --example hello --features render) > "$out/logs/build.log" 2>&1 || {
  cat "$out/logs/build.log"
  exit 3
}
cmp -s "$hello" "$undrawn" \
  && record "two hello builds" hello fail "HELLO_UNDRAWN_ROW made the same binary" \
  || record "two hello builds" hello pass "hello, and hello-undrawn-row built with HELLO_UNDRAWN_ROW=1"

echo "slate check"
"$slate" check "$here/visible.slate" > "$out/logs/check.log" 2>&1
rc=$?
[ $rc = 0 ] && grep -q '(9 tests,' "$out/logs/check.log" \
  && record "slate check reads the suite" all pass "$(head -1 "$out/logs/check.log")" \
  || record "slate check reads the suite" all fail "exit $rc: $(head -1 "$out/logs/check.log")"

# A copy that expects a script value: slate check names the line and offers
# assume.
mkdir -p "$out/script-value"
cp -R "$here/visible.slate" "$here/data" "$out/script-value/"
cat >> "$out/script-value/visible.slate" <<'EOF'

test "expects a script value" @hello {
  let ui = file json "data/hello.json"
  expect ui.rows == 24
}
EOF
line="$(grep -n '^  expect ui.rows == 24$' "$out/script-value/visible.slate" | cut -d: -f1)"
"$slate" check "$out/script-value/visible.slate" > "$out/logs/script-value.log" 2>&1
rc=$?
[ $rc = 2 ] && grep -q "visible.slate:$line:" "$out/logs/script-value.log" && grep -q 'assume' "$out/logs/script-value.log" \
  && record "slate check flags an expect on a script value" all pass "exit 2 at line $line: $(grep -m1 "visible.slate:$line:" "$out/logs/script-value.log" | cut -c1-140)" \
  || record "slate check flags an expect on a script value" all fail "exit $rc; see $out/logs/script-value.log"

cd "$here"

echo "hello (release, macOS)"
"$slate" drive --out "$out/hello" --steps visible.slate --tags hello --size 800x500 --format verbose \
  -- "$hello" > "$out/logs/hello.log" 2>&1
rc=$?
suite_items hello "$out/hello" 5
[ $rc = 0 ] || record "exit code" hello fail "exit $rc"
change_item hello "$out/hello" '#row-3' selected false true
change_item hello "$out/hello" '#remember' checked false true
change_item hello "$out/hello" '#fruit' expanded false true
change_item hello "$out/hello" '#message' focused false true
n="$(tree_only "$out/hello")"
[ "$n" -gt 0 ] && record "report: expects with nothing to compare" hello pass "$n marked tree only, as the states they check were there from the start" \
  || record "report: expects with nothing to compare" hello fail "none marked tree only"

echo "hello with row 3 undrawn (HELLO_UNDRAWN_ROW=1)"
mkdir -p "$out/undrawn-suite"
cp -R "$here/visible.slate" "$here/data" "$out/undrawn-suite/"
line="$(grep -n '^  expect #row-3 is selected$' "$here/visible.slate" | cut -d: -f1)"
(cd "$out/undrawn-suite" && "$slate" drive --out "$out/undrawn" --steps visible.slate --tags hello --size 800x500 \
  -- "$undrawn") > "$out/logs/undrawn.log" 2>&1
rc=$?
saw="$(python3 - "$out/undrawn/report.json" "$line" <<'EOF'
import json, sys
r = json.load(open(sys.argv[1]))
line = int(sys.argv[2])
bad = [t for t in r["tests"] if t["status"] != "passed"]
if len(bad) != 1 or bad[0]["name"] != "a row's selection shows":
    sys.exit(f"didn't pass: {[t['name'] + '=' + t['status'] for t in bad]}")
t = bad[0]
step = next(s for s in t["steps"] if s["index"] == t["failed_step"])
msg = t["problem"]["message"]
if step["line"] != line or not msg.startswith('"row-3" is selected in the tree, but its area looks the same'):
    sys.exit(f"failed at line {step['line']}: {msg}")
marked = any(st.get("failed_step") == step["index"]
             for s in t["steps"] for c in s.get("changes", []) if c["node"] == "#row-3"
             for st in c["states"])
if not marked:
    sys.exit("the report doesn't mark row-3's change as the failed one")
print(f"visible.slate:{line} `{step['step']}`: {msg}")
EOF
)"
pyrc=$?
[ $rc = 1 ] && [ $pyrc = 0 ] \
  && record "a copy fails at the undrawn state" hello-undrawn-row pass "exit 1, only there: $saw" \
  || record "a copy fails at the undrawn state" hello-undrawn-row fail "exit $rc: $saw"

if [ -n "$simulator" ]; then
  echo "slate_flutter example (iOS simulator $simulator)"
  example="$root/packages/slate_flutter/example"
  trap '"$slate" disconnect --as visible-ios > /dev/null 2>&1' EXIT
  # simctl install can wait on an authorization prompt, and can say it failed
  # when the app went on: give it 60 s, then ask whether the app is there.
  install_app() {
    perl -e 'alarm 60; exec @ARGV' xcrun simctl install "$simulator" \
      "$example/build/ios/iphonesimulator/Runner.app" > "$out/logs/install.log" 2>&1
    xcrun simctl get_app_container "$simulator" dev.slate.slateFlutterExample > /dev/null 2>&1
  }
  flutter="${FLUTTER:-flutter}"
  if (cd "$example" && "$flutter" build ios --simulator --debug > "$out/logs/flutter-build.log" 2>&1) \
    && install_app \
    && "$slate" connect --simulator dev.slate.slateFlutterExample --device "$simulator" --as visible-ios \
      > "$out/logs/connect.log" 2>&1; then
    "$slate" drive --to visible-ios --out "$out/flutter" --steps visible.slate --tags flutter \
      --format verbose > "$out/logs/flutter.log" 2>&1
    rc=$?
    suite_items flutter "$out/flutter" 4
    [ $rc = 0 ] || record "exit code" flutter fail "exit $rc"
    change_item flutter "$out/flutter" '#reset' disabled true false
    change_item flutter "$out/flutter" '#dark' checked false true
    change_item flutter "$out/flutter" '#more' expanded false true
    change_item flutter "$out/flutter" '#row-2' selected false true
    change_item flutter "$out/flutter" '#name' focused false true
    change_item flutter "$out/flutter" '#code' invalid false true
    "$slate" disconnect --as visible-ios > /dev/null 2>&1
  else
    record "build, install and connect" flutter fail "see $out/logs/flutter-build.log, install.log, connect.log"
  fi
fi

"$slate" cleanup --all > /dev/null 2>&1
echo
echo "$(grep -c '	pass	' "$results") passed, $(grep -c '	fail	' "$results") failed: $results"
exit $failed
