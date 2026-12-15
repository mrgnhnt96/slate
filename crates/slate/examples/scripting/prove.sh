#!/usr/bin/env bash
# Proves the test language's scripting features with one suite,
# scripting.slate: indexing, ${…} in strings, selectors and commands, if/else,
# return, the data stages and ??, shell env/input/result, file/env/log/save,
# dates and made-up data, node frames, http, before-all values and a test for
# each row of data. It runs the suite against the hello example (a release
# build on macOS) and, with --simulator, the slate_flutter example on that iOS
# simulator, and around it checks that slate check, the language server and
# the VS Code grammar know every form.
#
# api.py serves the suite's http lines. It is started here, not by a shell
# line in the suite: a shell line's command and every process it starts are
# stopped when the line ends.
#
# Each check writes one line to <out>/results.tsv: item, app, pass|fail, what
# it saw. Exits 1 when any check fails.
#
#   crates/slate/examples/scripting/prove.sh [--simulator UDID] [out-dir]
#
# The default out-dir is target/scripting. The simulator must be booted; the
# example is built with `flutter`, or $FLUTTER when set.
set -uo pipefail

simulator=""
while [ $# -gt 0 ]; do
  case "$1" in
    --simulator) simulator="$2"; shift 2 ;;
    *) break ;;
  esac
done

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
out="${1:-$root/target/scripting}"
rm -rf "$out"
mkdir -p "$out/logs"
out="$(cd "$out" && pwd)"
slate="$root/target/release/slate"
hello="$root/target/release/examples/hello"
results="$out/results.tsv"
: > "$results"
export SLATE_HOME="$out/home"
failed=0

record() {
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >> "$results"
  printf '  %-4s %-44s %-8s %s\n' "$3" "$1" "$2" "$4"
  [ "$3" = pass ] || failed=1
}

# The report's test statuses, "name=status" a line.
statuses() {
  python3 -c 'import json,sys; [print(t["name"]+"="+t["status"]) for t in json.load(open(sys.argv[1]))["tests"]]' "$1/report.json"
}

suite_items() {
  local app="$1" run="$2"
  local line test status
  while IFS= read -r line; do
    test="${line%=*}"
    status="${line##*=}"
    if [ "$status" = passed ]; then
      record "suite: $test" "$app" pass "passed"
    else
      record "suite: $test" "$app" fail "$status; see $run/report.html"
    fi
  done < <(statuses "$run")
}

# What one run of the suite shows beyond its tests passing.
run_items() {
  local app="$1" run="$2" log="$3"
  local tests
  tests="$(statuses "$run" | wc -l | tr -d ' ')"
  if [ "$tests" = 18 ] && ! statuses "$run" | grep -qv '=passed$'; then
    record "run scripting.slate" "$app" pass "18 tests (11, and 7 rows of 3 data-driven ones) passed"
  else
    record "run scripting.slate" "$app" fail "$tests tests; $(statuses "$run" | grep -cv '=passed$') didn't pass"
  fi
  statuses "$run" | grep -qx 'row 2 reads Row 2=passed' && statuses "$run" | grep -qx 'range row \[1\]=passed' \
    && statuses "$run" | grep -qx 'shell row beta=passed' \
    && record "a test for each row" "$app" pass "rows named from file json, a range and shell text | lines" \
    || record "a test for each row" "$app" fail "row tests missing or misnamed"
  [ ! -e "$here/pwned.txt" ] \
    && record "\${…} in a command is quoted" "$app" pass "\$(touch pwned.txt) in a value went in as data and never ran" \
    || record "\${…} in a command is quoted" "$app" fail "pwned.txt was made"
  local saved
  saved="$(python3 -c '
import json,sys
r=json.load(open(sys.argv[1]))
print(" ".join(sorted(s["path"].split("/")[-1] for t in r["tests"] for step in t["steps"] for s in step.get("saved",[]) if s["kind"]=="data")))' "$run/report.json")"
  [ "$saved" = "emails.txt made.json people.csv users-$app.json" ] \
    && [ -s "$run/files, env, log and save/people.csv" ] \
    && record "save" "$app" pass "$saved, listed as data" \
    || record "save" "$app" fail "saved: $saved"
  grep -q 'log users | map .email → \["ann@example.com"' "$log" && grep -q 'log now | format' "$log" \
    && python3 -c 'import json,sys; assert "log people[0]" in open(sys.argv[1]).read()' "$run/report.json" \
    && record "log" "$app" pass "log lines in verbose output and report.json" \
    || record "log" "$app" fail "no log lines"
  [ "$(grep -c '(now is 20[0-9][0-9]-' "$log")" = 1 ] \
    && record "now is said once" "$app" pass "$(grep -o 'let later = now + 3d → .*now is [0-9TZ:-]*)' "$log" | head -1)" \
    || record "now is said once" "$app" fail "$(grep -c '(now is ' "$log") lines say what now is"
  # A shown value is cut at 200 characters, so look for the secrets' starts.
  if grep -rqIE 'pw-not|tok-[0-9]' "$run" "$log"; then
    record "http secrets masked" "$app" fail "B2900: the http let line's own value shows $(grep -rhoIE '(password|session_token): \\?"(pw-not|tok-[0-9])[^"\\…]*' "$run" "$log" | tr -d '\\' | sort -u | tr '\n' ' ')unmasked"
  else
    record "http secrets masked" "$app" pass "a request's password and a reply's session_token are *** everywhere"
  fi
}

echo "building"
(cd "$root" && cargo build --quiet --release -p slate-cli -p slate-lsp \
  && cargo build --quiet --release -p slate --example hello --features render) || exit 3

python3 "$here/api.py" "$out/api.port" &
api_pid=$!
disown $api_pid
trap 'kill $api_pid 2>/dev/null; "$slate" disconnect --as scripting-ios > /dev/null 2>&1' EXIT
for _ in $(seq 50); do [ -s "$out/api.port" ] && break; sleep 0.1; done
export SCRIPTING_API="http://127.0.0.1:$(cat "$out/api.port")"

echo "slate check"
"$slate" check "$here/scripting.slate" > "$out/logs/check.log" 2>&1
rc=$?
[ $rc = 0 ] && grep -q '(14 tests,' "$out/logs/check.log" \
  && record "slate check reads the suite" all pass "$(head -1 "$out/logs/check.log")" \
  || record "slate check reads the suite" all fail "exit $rc: $(head -1 "$out/logs/check.log")"

# A broken copy: each line marked `// problem` has one, of each kind of form.
mkdir -p "$out/broken"
cp -R "$here/scripting.slate" "$here/data" "$out/broken/"
cat >> "$out/broken/scripting.slate" <<'EOF'

test "broken index" {
  let a = [1, 2]
  expect a[] == 1 // problem
}
test "broken fill" {
  type "${nobody}" into #x // problem
}
test "broken fill in a regex" {
  let n = 1
  expect "a" matches /${n}/ // problem
}
test "broken else" {
  if 1 == 1 {
  }
  else { // problem
  }
}
test "broken return" {
  return 3 // problem
}
test "broken call result" {
  expect row_label(1) == "Row 1" // problem
}
test "broken stage" {
  let x = [1] | wobble // problem
}
test "broken ??" {
  let x = ?? 1 // problem
}
test "broken shell option" {
  let r = shell result "true" timeout 1s timeout 2s // problem
}
test "broken file" {
  let f = file yaml "a.yaml" // problem
}
test "broken env" {
  let e = env() // problem
}
test "broken save" {
  save 1 to "x.xml" // problem
}
test "broken fake" {
  let d = random digits 0 // problem
}
test "broken http" {
  let h = http fetch "http://x" // problem
}
test "broken http scheme" {
  let h = http get "ftp://x" // problem
}
test "broken before-all value" {
  let seeded = 1 // problem
}
test "broken rows from the tree ${x.id}" for x in find #a { // problem
  wait 1ms
}
test "broken rows from before all ${x}" for x in [api] { // problem
  wait 1ms
}
test "broken row shadows ${api}" for api in [1] { // problem
  wait 1ms
}
EOF
problems="$(grep -n '// problem$' "$out/broken/scripting.slate" | cut -d: -f1)"
"$slate" check "$out/broken/scripting.slate" > "$out/logs/broken.log" 2>&1
rc=$?
told=""
untold=""
for n in $problems; do
  if grep -q "scripting.slate:$n:" "$out/logs/broken.log"; then told="$told $n"; else untold="$untold $n"; fi
done
[ $rc = 2 ] && [ -z "$untold" ] \
  && record "slate check on a broken copy" all pass "exit 2; each of $(echo $problems | wc -w | tr -d ' ') broken forms told at its line" \
  || record "slate check on a broken copy" all fail "exit $rc; not told:$untold"

# Two problems only a run finds: the values aren't known before it.
mkdir -p "$out/runtime"
printf 'test "span" {\n  let d = now + 3\n}\ntest "format" {\n  let d = now | format "yyyy-QQ"\n}\n' > "$out/runtime/runtime.slate"
"$slate" drive --out "$out/runtime-run" --steps "$out/runtime/runtime.slate" --size 800x500 --format verbose \
  -- "$hello" > "$out/logs/runtime.log" 2>&1
rc=$?
[ $rc = 3 ] && grep -q 'add a unit to the number' "$out/logs/runtime.log" && grep -q "Q isn't a field" "$out/logs/runtime.log" \
  && record "run-time value errors" hello pass "now + 3 and format \"yyyy-QQ\" fail their line, saying why" \
  || record "run-time value errors" hello fail "exit $rc"

echo "language server"
python3 "$here/lsp_probe.py" "$root/target/release/slate-lsp" "$here/scripting.slate" "$out/broken/scripting.slate" \
  $problems > "$out/logs/lsp.log" 2>&1
lsp=$?
while IFS=$'\t' read -r status item saw; do
  record "$item" all "$status" "$saw"
done < <(grep -E '^(pass|fail)	' "$out/logs/lsp.log")
[ $lsp = 0 ] || grep -qE '^fail	' "$out/logs/lsp.log" || record "lsp probe" all fail "$(tail -1 "$out/logs/lsp.log")"

echo "VS Code grammar"
(cd "$root/editors/vscode" && npm ci --no-audit --no-fund --silent && npx tsc -p . \
  && node --test out/test/grammar.test.js) > "$out/logs/grammar.log" 2>&1
rc=$?
cases="$(sed -n 's/^ℹ pass //p' "$out/logs/grammar.log")"
[ $rc = 0 ] && record "VS Code grammar test" all pass "$cases cases pass, one for each new form" \
  || record "VS Code grammar test" all fail "exit $rc; see logs/grammar.log"

cd "$here"

echo "hello (release, macOS)"
SCRIPTING_APP=hello "$slate" drive --out "$out/hello" --steps scripting.slate --size 800x500 --format verbose \
  -- "$hello" > "$out/logs/hello.log" 2>&1
rc=$?
suite_items hello "$out/hello"
run_items hello "$out/hello" "$out/logs/hello.log"
[ $rc = 0 ] || record "exit code" hello fail "exit $rc"

if [ -n "$simulator" ]; then
  echo "slate_flutter example (iOS simulator $simulator)"
  example="$root/packages/slate_flutter/example"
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
    && "$slate" connect --simulator dev.slate.slateFlutterExample --device "$simulator" --as scripting-ios \
      > "$out/logs/connect.log" 2>&1; then
    SCRIPTING_APP=flutter "$slate" drive --to scripting-ios --out "$out/flutter" --steps scripting.slate \
      --format verbose > "$out/logs/flutter.log" 2>&1
    rc=$?
    suite_items flutter "$out/flutter"
    run_items flutter "$out/flutter" "$out/logs/flutter.log"
    [ $rc = 0 ] || record "exit code" flutter fail "exit $rc"
    "$slate" disconnect --as scripting-ios > /dev/null 2>&1
  else
    record "build, install and connect" flutter fail "see $out/logs/flutter-build.log, install.log, connect.log"
  fi
fi

# Every run's after all deleted the user its before all made.
state="$(curl -s "$SCRIPTING_API/state")"
python3 -c 'import json,sys; s=json.loads(sys.argv[1]); assert s["made"]==[] and s["deleted"]' "$state" \
  && record "after all reads before-all values" all pass "every seeded user deleted: $(python3 -c 'import json,sys; print(len(json.loads(sys.argv[1])["deleted"]))' "$state") deletes, none left" \
  || record "after all reads before-all values" all fail "$state"

"$slate" cleanup --all > /dev/null 2>&1
echo
echo "$(grep -c '	pass	' "$results") passed, $(grep -c '	fail	' "$results") failed: $results"
exit $failed
