#!/usr/bin/env bash
# Proves the feature checklist: runs hello/hello.slate against the hello
# example and kaepora/kaepora.slate against kaepora-mac, hidden, and around
# them every command and option the checklist names (formats, exit codes,
# config, instances, parallel runs, seed replay, secrets, baselines,
# breakpoints, the id doctor, the language server and the VS Code extension).
# Both suites take their names from a global.slate beside slate.toml, and
# hello.slate its functions from lib/helpers.slate; before and after blocks
# in all three wrap the tests.
# Each check writes one line to <out>/results.tsv: item, app, pass|fail, what
# it saw. Exits 1 when any check fails.
#
#   crates/slate/examples/checklist/prove.sh [out-dir]   (default: target/checklist)
#
# Kaepora is checked when kaepora-mac is on the PATH: a debug build (GPUI
# release builds never serve) linked against this checkout's slate, e.g. from
# a clone of kaepora's main:
#   cargo build -p kaepora-mac --features render \
#     --config 'patch."https://github.com/mrgnhnt96/slate".slate.path="<this repo>/crates/slate"'
set -uo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/../../../.." && pwd)"
out="${1:-$root/target/checklist}"
rm -rf "$out"
mkdir -p "$out/logs"
out="$(cd "$out" && pwd)"
slate="$root/target/release/slate"
results="$out/results.tsv"
: > "$results"
export SLATE_HOME="$out/home"
export CHECKLIST_PASSWORD=hunter2
failed=0

record() {
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >> "$results"
  printf '  %-4s %-28s %-8s %s\n' "$3" "$1" "$2" "$4"
  [ "$3" = pass ] || failed=1
}

# check ITEM APP DETAIL -- command...: pass when the command succeeds.
check() {
  local item="$1" app="$2" detail="$3"
  shift 4
  if "$@" >> "$out/logs/checks.log" 2>&1; then
    record "$item" "$app" pass "$detail"
  else
    record "$item" "$app" fail "$detail"
  fi
}

# drive NAME [flags...]: a run, its stdout and stderr in logs/NAME.log, its
# exit code in $rc.
drive() {
  local name="$1"
  shift
  "$slate" drive --out "$out/$name" "$@" > "$out/logs/$name.log" 2>&1
  rc=$?
}

# The report's test statuses, "name=status" a line.
statuses() {
  python3 -c 'import json,sys; [print(t["name"]+"="+t["status"]) for t in json.load(open(sys.argv[1]))["tests"]]' "$1/report.json"
}

all_passed() {
  [ -f "$1/report.json" ] && ! statuses "$1" | grep -qv '=passed$'
}

frontmost() {
  osascript -e 'tell application "System Events" to tell (first application process whose frontmost is true) to return (name as text)'
}

# The layers of the app's windows that are on screen, for the app named $1.
# Windows the app keeps off screen (onscreen 0) are left out: nobody sees them.
window_layer() {
  osascript -l JavaScript - "$1" <<'EOF' 2>/dev/null
function run(argv) {
  ObjC.import("CoreGraphics");
  const list = ObjC.deepUnwrap(ObjC.castRefToObject($.CGWindowListCopyWindowInfo($.kCGWindowListOptionAll, 0)));
  return list.filter(w => w.kCGWindowOwnerName === argv[0] && w.kCGWindowIsOnscreen && w.kCGWindowBounds.Height > 100)
    .map(w => `layer=${w.kCGWindowLayer}`).join("\n");
}
EOF
}

# hidden APP NAME command...: runs it while watching that the app never comes
# to the front and its window sits below the desktop; "hidden" in $hidden.
hidden() {
  local app="$1" name="$2"
  shift 2
  local log="$out/logs/$name.frontmost" layers="$out/logs/$name.layers"
  : > "$layers"
  (while true; do frontmost >> "$log" 2>/dev/null; sleep 0.1; done) &
  local watcher=$!
  (while true; do window_layer "$app" >> "$layers"; sleep 0.5; done) &
  local layer=$!
  "$@"
  kill "$watcher" "$layer" 2>/dev/null
  wait "$watcher" "$layer" 2>/dev/null
  if grep -qx "$app" "$log"; then
    hidden="came to the front"
  elif ! grep -q 'layer=-2147483624' "$layers"; then
    hidden="window not seen below the desktop"
  elif grep -v 'layer=-2147483624' "$layers" | grep -q layer=; then
    hidden="window above the desktop at one point"
  else
    hidden=hidden
  fi
}

suite_items() {
  local app="$1" run="$2"
  local line test status
  while IFS= read -r line; do
    test="${line%=*}"
    status="${line##*=}"
    if [ "$status" = passed ]; then
      record "suite: $test" "$app" pass "the test passed"
    else
      record "suite: $test" "$app" fail "the test $status; see $run/report.html"
    fi
  done < <(statuses "$run")
}

echo "building"
(cd "$root" && cargo build --quiet --release -p slate-cli -p slate-lsp && cargo build --quiet -p slate --example hello --features render) || exit 3

echo "check"
check "slate check" all "both suites read" -- "$slate" check "$here/hello" "$here/kaepora"
mkdir -p "$out/broken"
printf 'test "broken" {\n  tap #a nth\n}\n' > "$out/broken/broken.slate"
"$slate" check "$out/broken" > "$out/logs/broken.log" 2>&1
rc=$?
[ $rc = 2 ] && record "exit 2: doesn't read" all pass "slate check on a broken file exits 2" \
  || record "exit 2: doesn't read" all fail "exit $rc"
mkdir -p "$out/circle"
printf 'import "b.slate"\ntest "t" {\n  wait 1ms\n}\n' > "$out/circle/a.slate"
printf 'import "a.slate"\n' > "$out/circle/b.slate"
"$slate" check "$out/circle/a.slate" > "$out/logs/circle.log" 2>&1
rc=$?
[ $rc = 2 ] && grep -q "files can't import in a circle" "$out/logs/circle.log" \
  && record "import errors" all pass "an import circle is told at the import line, exit 2" \
  || record "import errors" all fail "exit $rc"

cd "$here/hello"

echo "hello: the whole suite, hidden"
hidden hello hello-full drive hello-full --steps hello.slate --format verbose
if [ $rc = 0 ] && all_passed "$out/hello-full"; then
  record "run hello.slate" hello pass "7 tests passed, exit 0"
else
  record "run hello.slate" hello fail "exit $rc"
fi
suite_items hello "$out/hello-full"
[ "$hidden" = hidden ] && record "hidden" hello pass "never frontmost; window below the desktop" \
  || record "hidden" hello fail "$hidden"
grep -q ' → alias (line ' "$out/logs/hello-full.log" && grep -q ' → field (line ' "$out/logs/hello-full.log" \
  && record "resolution logging" hello pass "verbose says what each alias and screen field became" \
  || record "resolution logging" hello fail "no resolution lines in verbose output"
grep -q ' line [0-9]* of lib/helpers.slate$' "$out/logs/hello-full.log" \
  && grep -q ' → function (line [0-9]* of lib/helpers.slate)' "$out/logs/hello-full.log" \
  && grep -q ' → alias (line [0-9]* of global.slate)' "$out/logs/hello-full.log" \
  && grep -q ' → field (line [0-9]* of global.slate)' "$out/logs/hello-full.log" \
  && record "imports, global file" hello pass "functions from an imported file, aliases and screens from global.slate, each told at its own file's line" \
  || record "imports, global file" hello fail "no steps or names from lib/helpers.slate and global.slate"
python3 "$here/hooks_probe.py" "$out/hello-full/report.json" --each lib/helpers.slate hello.slate \
  --after-each hello.slate --before-all global.slate --after-all global.slate > "$out/logs/hooks-hello.log" 2>&1 \
  && record "before and after blocks" hello pass "global.slate's before all first and after all last; every test inside lib/helpers.slate's then hello.slate's before each, and hello.slate's after each seeing test.status passed" \
  || record "before and after blocks" hello fail "$(head -1 "$out/logs/hooks-hello.log")"
for file in report.html report.json junit.xml; do
  [ -s "$out/hello-full/$file" ] || missing_report=1
done
[ -z "${missing_report:-}" ] && record "html report" hello pass "report.html, report.json and junit.xml written" \
  || record "html report" hello fail "a report file is missing"
ls "$out/home/instances/"hello-*.data/seeded.txt > /dev/null 2>&1 \
  && record "seed data dir" hello pass "seed/seeded.txt copied into the instance's data folder" \
  || record "seed data dir" hello fail "no seeded.txt in an instance's data folder"
compares="$(grep -c 'compare "' "$out/logs/hello-full.log")"
[ "$compares" -ge 3 ] && grep -q '^  = baselines (' "$out/logs/hello-full.log" \
  && record "baselines" hello pass "$compares compares (tolerance, allow %, masks by node) matched" \
  || record "baselines" hello fail "baselines test didn't pass"

echo "hello: formats"
drive fmt-text --steps hello.slate --tags selectors --format text
grep -q '^✓ selectors' "$out/logs/fmt-text.log" && record "format text" hello pass "a line a test" \
  || record "format text" hello fail "exit $rc"
"$slate" drive --out "$out/fmt-json" --steps hello.slate --tags selectors --format json > "$out/fmt.json" 2> "$out/logs/fmt-json.log"
python3 -c 'import json,sys; r=json.load(open(sys.argv[1])); assert r["tests"][0]["status"]=="passed"' "$out/fmt.json" \
  && record "format json" hello pass "stdout is the report as one JSON object" || record "format json" hello fail "didn't parse"
"$slate" drive --out "$out/fmt-ndjson" --steps hello.slate --tags selectors --format ndjson > "$out/fmt.ndjson" 2> "$out/logs/fmt-ndjson.log"
python3 -c '
import json,sys
kinds=[json.loads(l)["event"] for l in open(sys.argv[1])]
assert kinds[0]=="run" and kinds[-1]=="run_end" and {"test","step","test_end"} <= set(kinds)' "$out/fmt.ndjson" \
  && record "format ndjson" hello pass "run, test, step, test_end, run_end events" || record "format ndjson" hello fail "events missing"
"$slate" drive --out "$out/fmt-junit" --steps hello.slate --tags selectors --format junit > "$out/fmt.xml" 2> "$out/logs/fmt-junit.log"
python3 -c 'import sys,xml.etree.ElementTree as E; assert E.parse(sys.argv[1]).getroot().iter("testcase")' "$out/fmt.xml" \
  && grep -q '<testcase' "$out/fmt.xml" && record "format junit" hello pass "JUnit XML on stdout" || record "format junit" hello fail "no testcase"

echo "hello: shots and recording"
drive shots --steps hello.slate --tags selectors,flow --shots every --record --video gif
ends="$(ls "$out/shots/captures/"*-end.png 2>/dev/null | wc -l | tr -d ' ')"
gifs="$(ls "$out/shots/captures/"*.gif 2>/dev/null | wc -l | tr -d ' ')"
[ "$ends" = 2 ] && record "shots every test" hello pass "captures/<test>-end.png for both tests" \
  || record "shots every test" hello fail "$ends end shots"
[ "$gifs" -ge 2 ] && record "recording" hello pass "$gifs GIF recordings" || record "recording" hello fail "$gifs recordings"

echo "hello: failures"
drive fails --steps fails.slate
[ $rc = 1 ] && record "exit 1: a test failed" hello pass "fails.slate exits 1" || record "exit 1: a test failed" hello fail "exit $rc"
python3 "$here/hooks_probe.py" "$out/fails/report.json" --after-each fails.slate > "$out/logs/hooks-fails.log" 2>&1 \
  && record "after each on a failed test" hello pass "fails.slate's after each played after each of its failing tests and saw test.status failed" \
  || record "after each on a failed test" hello fail "$(head -1 "$out/logs/hooks-fails.log")"
grep -q 'nearest: Button "Clicked 0 times"' "$out/logs/fails.log" \
  && record "wait-for last reason" hello pass "a timed-out wait names the nearest node" || record "wait-for last reason" hello fail "no nearest"
grep -q '24 nodes are listitem in #rows' "$out/logs/fails.log" \
  && record "strict errors" hello pass "an action on 24 matches fails, naming them" || record "strict errors" hello fail "no strict error"
[ -f "$out/fails/on error plays its lines/on-error.png" ] \
  && record "on error" hello pass "the on error block's shot was saved" || record "on error" hello fail "no on-error.png"
shots="$(ls "$out/fails/captures/"*-failure.png 2>/dev/null | wc -l | tr -d ' ')"
[ "$shots" = 4 ] && record "shots on failure" hello pass "captures/<test>-failure.png for each of 4" \
  || record "shots on failure" hello fail "$shots failure shots"
grep -q 'differ from the baseline' "$out/logs/fails.log" \
  && record "baseline mismatch" hello pass "a changed window fails its compare and saves a diff" \
  || record "baseline mismatch" hello fail "no mismatch"
drive exit3 --steps hello.slate -- /nonexistent/app
[ $rc = 3 ] && record "exit 3: no app" hello pass "an app that isn't there exits 3" || record "exit 3: no app" hello fail "exit $rc"
env -u CHECKLIST_PASSWORD bash -c '"$0" drive --out "$1/exit4" --steps hello.slate --tags values > "$1/logs/exit4.log" 2>&1' "$slate" "$out"
rc=$?
[ $rc = 4 ] && grep -q password "$out/logs/exit4.log" \
  && record "exit 4: options wrong" hello pass "the secret with no value exits 4, naming it" \
  || record "exit 4: options wrong" hello fail "exit $rc"
drive exit0 --steps hello.slate --tags selectors
[ $rc = 0 ] && record "exit 0: passed" hello pass "a passing run exits 0" || record "exit 0: passed" hello fail "exit $rc"

echo "hello: values, seed replay, secrets"
drive seed-a --steps hello.slate --tags values --seed 42 --format verbose
drive seed-b --steps hello.slate --tags values --seed 42 --format verbose
grep 'random' "$out/logs/seed-a.log" | sed 's/ ([0-9]*ms)//' > "$out/seed-a.picks"
grep 'random' "$out/logs/seed-b.log" | sed 's/ ([0-9]*ms)//' > "$out/seed-b.picks"
[ -s "$out/seed-a.picks" ] && cmp -s "$out/seed-a.picks" "$out/seed-b.picks" && grep -q 'seed 42' "$out/logs/seed-a.log" \
  && record "seeded random, --seed replay" hello pass "$(wc -l < "$out/seed-a.picks" | tr -d ' ') picks the same on both runs" \
  || record "seeded random, --seed replay" hello fail "picks differ"
if grep -rqI hunter2 "$out" --exclude=prove.sh; then
  record "masked secrets" hello fail "the password shows in $(grep -rlI hunter2 "$out" | head -1)"
else
  grep -q '"\*\*\*"' "$out/logs/seed-a.log" && record "masked secrets" hello pass "typed as *** in every log and report" \
    || record "masked secrets" hello fail "no *** seen"
fi

echo "hello: config"
printf '[app]\nreuse = true\nport = 7670\n' > "$out/project.toml"
"$slate" config hello.slate --var user=Bo --config "$out/project.toml" > "$out/logs/config.log" 2>&1
grep -q 'size       800x500' "$out/logs/config.log" && grep -q 'reuse      true' "$out/logs/config.log" \
  && grep -q 'port       7670' "$out/logs/config.log" && grep -q 'var user = "Bo"  (command line)' "$out/logs/config.log" \
  && grep -q 'var password = \*\*\*' "$out/logs/config.log" \
  && record "config file, precedence" hello pass "app block over the files, project file over the folder's, --var over the default; the secret ***" \
  || record "config file, precedence" hello fail "see logs/config.log"

echo "hello: instances"
drive reuse-1 --steps hello.slate --tags selectors --config "$out/project.toml"
r1=$rc
drive reuse-2 --steps hello.slate --tags selectors --config "$out/project.toml"
if [ $r1 = 0 ] && [ $rc = 0 ] && grep -q launched "$out/logs/reuse-1.log" && ! grep -q launched "$out/logs/reuse-2.log"; then
  record "instance reuse" hello pass "the second run took the instance the first left running"
else
  record "instance reuse" hello fail "exit $r1/$rc"
fi
"$slate" health > "$out/logs/health.log" 2>&1
grep -q 'answers\|ok\|up' "$out/logs/health.log" && record "health" hello pass "$(head -1 "$out/logs/health.log")" \
  || record "health" hello fail "$(head -1 "$out/logs/health.log")"
"$slate" cleanup > "$out/logs/cleanup.log" 2>&1
"$slate" health > "$out/logs/health-after.log" 2>&1
! grep -q 'answers' "$out/logs/health-after.log" && record "cleanup" hello pass "$(head -1 "$out/logs/cleanup.log")" \
  || record "cleanup" hello fail "an instance still answers"
"$slate" up --count 2 > "$out/logs/up.log" 2>&1
up=$?
"$slate" health > "$out/logs/health-up.log" 2>&1
[ $up = 0 ] && [ "$(grep -c 'answers' "$out/logs/health-up.log")" -ge 2 ] \
  && record "slate up" hello pass "two instances up and answering" || record "slate up" hello fail "exit $up"
"$slate" cleanup > /dev/null 2>&1
# SO_REUSEADDR, as slate's own bind uses: the last instance's closed
# connections still sit in TIME_WAIT on 7650, which a plain bind refuses.
python3 -c 'import socket,time; s=socket.socket(); s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); s.bind(("127.0.0.1",7650)); s.listen(); time.sleep(120)' &
holder=$!
sleep 0.5
held=no
kill -0 $holder 2>/dev/null && held=yes
drive free-port --steps hello.slate --tags selectors
kill $holder 2>/dev/null
port="$(sed -n 's/.* on port \([0-9]*\).*/\1/p' "$out/logs/free-port.log" | head -1)"
[ $held = yes ] && [ $rc = 0 ] && [ -n "$port" ] && [ "$port" != 7650 ] \
  && record "free port" hello pass "7650 was taken; launched on $port" || record "free port" hello fail "port held: $held; launched on $port, exit $rc"
drive lease-a --steps hello.slate --tags selectors &
lease_a=$!
sleep 0.2
"$slate" drive --out "$out/lease-b" --steps hello.slate --tags selectors > "$out/logs/lease-b.log" 2>&1
rb=$?
wait $lease_a
ra=$?
slots="$(cat "$out/logs/lease-a.log" "$out/logs/lease-b.log" | sed -n 's/.*launched \(hello-[0-9a-f]*-[0-9]*\).*/\1/p' | sort -u | wc -l | tr -d ' ')"
[ $ra = 0 ] && [ $rb = 0 ] && [ "$slots" = 2 ] \
  && record "leases" hello pass "two runs at once each leased an instance of its own" || record "leases" hello fail "slots $slots"

echo "hello: parallel"
drive parallel --steps hello.slate fails.slate --parallel 3
tests="$(python3 -c 'import json,sys; print(len(json.load(open(sys.argv[1]))["tests"]))' "$out/parallel/report.json" 2>/dev/null)"
launched="$(grep -c launched "$out/logs/parallel.log")"
[ $rc = 1 ] && [ "$tests" = 11 ] && [ "$launched" = 3 ] \
  && record "parallel N, merged report" hello pass "3 instances, one report of 11 tests from two files" \
  || record "parallel N, merged report" hello fail "exit $rc, $tests tests, $launched launched"

echo "hello: baselines accepted"
mkdir -p "$out/baselines-new"
cp -R hello.slate global.slate lib "$out/baselines-new/"
drive bl-update --steps "$out/baselines-new/hello.slate" --tags visual --config "$here/hello/slate.toml" --update-baselines
saved="$(ls "$out/baselines-new/baselines/gpui-macos/"*.png 2>/dev/null | wc -l | tr -d ' ')"
drive bl-again --steps "$out/baselines-new/hello.slate" --tags visual --config "$here/hello/slate.toml"
[ "$saved" = 3 ] && [ $rc = 0 ] && record "update baselines" hello pass "--update-baselines saved 3, then they matched" \
  || record "update baselines" hello fail "$saved saved, exit $rc"

echo "hello: breakpoints"
line="$(grep -n 'test "debug and resolution"' hello.slate | cut -d: -f1)"
printf 'step\nresume\nresume\n' | "$slate" drive --out "$out/break" --steps hello.slate --tags debug \
  --break-at "hello.slate:$((line + 1))" --break-at "hello.slate:$((line + 3))" > "$out/break.ndjson" 2> "$out/logs/break.log"
rc=$?
paused="$(grep -c '"event":"paused"' "$out/break.ndjson")"
[ $rc = 0 ] && [ "$paused" = 3 ] && grep -q '"event":"test_end".*"passed"' "$out/break.ndjson" \
  && record "breakpoints over stdin" hello pass "paused at 2 lines and a step; resumed to a pass" \
  || record "breakpoints over stdin" hello fail "exit $rc, $paused pauses"
printf 'stop\n' | "$slate" drive --out "$out/break-stop" --steps hello.slate --tags debug \
  --break-at "hello.slate:$((line + 1))" > "$out/break-stop.ndjson" 2>> "$out/logs/break.log"
grep -q '"event":"test_end".*"skipped"' "$out/break-stop.ndjson" \
  && record "breakpoint stop" hello pass "stop ends the run there" || record "breakpoint stop" hello fail "not stopped"
helper="$(grep -n '^  clear home.field' lib/helpers.slate | cut -d: -f1)"
printf 'resume\n' | "$slate" drive --out "$out/break-import" --steps hello.slate --tags debug \
  --break-at "lib/helpers.slate:$helper" > "$out/break-import.ndjson" 2>> "$out/logs/break.log"
rc=$?
[ $rc = 0 ] && grep -q "\"event\":\"paused\",\"file\":\"lib/helpers.slate\",\"line\":$helper," "$out/break-import.ndjson" \
  && record "breakpoint in an imported file" hello pass "paused at lib/helpers.slate:$helper, inside greet()" \
  || record "breakpoint in an imported file" hello fail "exit $rc"

echo "hello: id doctor"
printf '// nothing to skip in hello\n#nope\n' > "$out/skip.txt"
"$slate" doctor ids --steps hello.slate --exclude-tags visual --out "$out/doctor" --skip "$out/skip.txt" --json > "$out/doctor.json" 2> "$out/logs/doctor.log"
rc=$?
python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert d["screens"]>10 and not d["duplicates"] and not d["missing"]' "$out/doctor.json" && [ $rc = 0 ] \
  && record "id doctor (steps)" hello pass "$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["screens"])' "$out/doctor.json") screens the tests pass through, no findings" \
  || record "id doctor (steps)" hello fail "exit $rc"
"$slate" connect --mac --as checklist-hello --size 800x500 -- "$root/target/debug/examples/hello" > "$out/logs/connect.log" 2>&1
"$slate" doctor ids --to checklist-hello > "$out/logs/doctor-to.log" 2>&1
rc=$?
"$slate" tree --to checklist-hello > "$out/hello-tree.json" 2>> "$out/logs/connect.log"
"$slate" disconnect --as checklist-hello >> "$out/logs/connect.log" 2>&1
[ $rc = 0 ] && grep -q '"row-24"' "$out/hello-tree.json" \
  && record "id doctor (--to)" hello pass "$(tail -1 "$out/logs/doctor-to.log")" || record "id doctor (--to)" hello fail "exit $rc"
check "id doctor findings, --skip" hello "unit tests: duplicates, missing ids, skip file" -- \
  cargo test --quiet --manifest-path "$root/Cargo.toml" -p slate-cli doctor

echo "editor"
check "language server" all "diagnostics (global.slate's names read), definition, completion over stdio" -- \
  python3 "$here/lsp_probe.py" "$root/target/release/slate-lsp" "$here/kaepora/kaepora.slate" "all_mail("
check "VS Code extension, tree inspector" all "the extension's tests (grammar, runs, debug adapter, app tree)" -- \
  sh -c "cd '$root/editors/vscode' && npm ci --no-audit --no-fund --silent && npm test"

if command -v kaepora-mac > /dev/null; then
  cd "$here/kaepora"
  echo "kaepora: the whole suite, hidden"
  hidden kaepora-mac kae-full drive kae-full --steps kaepora.slate --format verbose
  if [ $rc = 0 ] && all_passed "$out/kae-full"; then
    record "run kaepora.slate" kaepora pass "6 tests passed, exit 0"
  else
    record "run kaepora.slate" kaepora fail "exit $rc"
  fi
  suite_items kaepora "$out/kae-full"
  [ "$hidden" = hidden ] && record "hidden" kaepora pass "never frontmost; window below the desktop" \
    || record "hidden" kaepora fail "$hidden"
  grep -q ' → alias (line [0-9]* of global.slate)' "$out/logs/kae-full.log" \
    && grep -q ' → field (line [0-9]* of global.slate)' "$out/logs/kae-full.log" \
    && record "global file" kaepora pass "aliases and the mail screen from global.slate" \
    || record "global file" kaepora fail "no names from global.slate"
  python3 "$here/hooks_probe.py" "$out/kae-full/report.json" --each kaepora.slate \
    --before-all global.slate --after-all kaepora.slate > "$out/logs/hooks-kae.log" 2>&1 \
    && record "before and after blocks" kaepora pass "global.slate's before all waits for mail; kaepora.slate's before each finds no filter left from the test before, its after all plays last" \
    || record "before and after blocks" kaepora fail "$(head -1 "$out/logs/hooks-kae.log")"
  ls -d "$out/home/instances/"kaepora-mac-*.data/no-mail > /dev/null 2>&1 \
    && record "seed data dir" kaepora pass "KAEPORA_HOME seeded empty from seed/no-mail" \
    || record "seed data dir" kaepora fail "no seeded no-mail folder"
  drive kae-par --steps kaepora.slate --parallel 2 --exclude-tags visual --format junit
  launched="$(grep -c launched "$out/logs/kae-par.log")"
  [ $rc = 0 ] && [ "$launched" = 2 ] && grep -q '<testcase' "$out/logs/kae-par.log" \
    && record "parallel N, merged report" kaepora pass "2 instances, one JUnit report" \
    || record "parallel N, merged report" kaepora fail "exit $rc, $launched launched"
  line="$(grep -n 'test "actions"' kaepora.slate | cut -d: -f1)"
  printf 'resume\n' | "$slate" drive --out "$out/kae-break" --steps kaepora.slate --tags actions \
    --break-at "kaepora.slate:$((line + 2))" > "$out/kae-break.ndjson" 2> "$out/logs/kae-break.log"
  rc=$?
  [ $rc = 0 ] && grep -q '"event":"paused"' "$out/kae-break.ndjson" \
    && record "breakpoints over stdin" kaepora pass "paused, resumed to a pass" \
    || record "breakpoints over stdin" kaepora fail "exit $rc"
  "$slate" doctor ids --steps kaepora.slate --exclude-tags visual --out "$out/kae-doctor" --json > "$out/kae-doctor.json" 2> "$out/logs/kae-doctor-steps.log"
  rc=$?
  python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); assert d["screens"]>10 and not d["duplicates"] and not d["missing"]' "$out/kae-doctor.json" && [ $rc = 0 ] \
    && record "id doctor (steps)" kaepora pass "$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["screens"])' "$out/kae-doctor.json") screens the tests pass through, no findings" \
    || record "id doctor (steps)" kaepora fail "exit $rc"
  mkdir -p "$out/kae-home"
  "$slate" connect --mac --as checklist-kaepora --size 1280x820 -- env KAEPORA_HOME="$out/kae-home" \
    kaepora-mac --sample "$out/kae-home/sample" --theme c > "$out/logs/kae-connect.log" 2>&1
  "$slate" doctor ids --to checklist-kaepora > "$out/logs/kae-doctor.log" 2>&1
  rc=$?
  "$slate" tree --to checklist-kaepora > "$out/kae-tree.json" 2>> "$out/logs/kae-connect.log"
  "$slate" disconnect --as checklist-kaepora >> "$out/logs/kae-connect.log" 2>&1
  nodes="$(grep -c '"role"' "$out/kae-tree.json")"
  [ $rc = 0 ] && [ "$nodes" -gt 20 ] && grep -q '"conversations"' "$out/kae-tree.json" \
    && record "id doctor (--to)" kaepora pass "$nodes nodes; $(tail -1 "$out/logs/kae-doctor.log")" \
    || record "id doctor (--to)" kaepora fail "exit $rc, $nodes nodes: $(tail -1 "$out/logs/kae-doctor.log")"
  "$slate" cleanup --all > /dev/null 2>&1
else
  record "kaepora" kaepora fail "kaepora-mac isn't on the PATH"
fi

"$slate" cleanup --all > /dev/null 2>&1
echo
echo "$(grep -c '	pass	' "$results") passed, $(grep -c '	fail	' "$results") failed: $results"
exit $failed
