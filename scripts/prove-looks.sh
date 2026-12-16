#!/usr/bin/env bash
# Proves that a fixed clock makes screenshot baselines hold with no mask over
# the time (docs/time-and-look.md), in every look, with one suite:
# crates/slate/examples/looks/looks.slate. Its slate.toml fixes the time at
# 2026-03-14T09:26 UTC; this script launches the app once for each look:
#
#   light      appearance light, locale en-US
#   dark       appearance dark,  locale en-US
#   de-DE      appearance light, locale de-DE
#   text-1.5   appearance light, locale en-US, text size 1.5
#
# and names it with --var look=…, so each look compares against its own
# baseline, baselines/<kit>-<platform>/<look>.png. Each test reads the clock
# the app shows, then compares the whole window with tolerance 0 and no mask.
# It plays the @hello tests on the hello example built for release and, with
# --simulator, the @flutter tests on the slate_flutter example on that booted
# iOS simulator, and plays every look twice, from a fresh launch each time:
# both runs have to match the baselines exactly.
#
# Then it plays a copy of the suite whose slate.toml doesn't fix the time,
# and without its clock expect, in the light look on each app, and checks it
# fails at the compare: the clock is in the baseline, unmasked.
#
# Each check writes one line to <out>/results.tsv: item, app, pass|fail, what
# it saw. Exits 1 when any check fails.
#
#   scripts/prove-looks.sh [--simulator UDID] [--update] [out-dir]
#
# --update records each look's baseline again before the proof runs (do it
# when the apps' look changes on purpose, and look at the pictures). The
# default out-dir is target/slate-proof/looks. The simulator must be booted;
# the example is built with `flutter`, or $FLUTTER when set. The Flutter
# baselines are an iPhone 17 simulator's: another size of phone fails them.
set -uo pipefail

simulator=""
update=0
while [ $# -gt 0 ]; do
  case "$1" in
    --simulator) simulator="$2"; shift 2 ;;
    --update) update=1; shift ;;
    *) break ;;
  esac
done

root="$(cd "$(dirname "$0")/.." && pwd)"
here="$root/crates/slate/examples/looks"
out="${1:-$root/target/slate-proof/looks}"
rm -rf "$out"
mkdir -p "$out/logs"
out="$(cd "$out" && pwd)"
slate="$root/target/release/slate"
hello="$root/target/release/examples/hello"
example="$root/packages/slate_flutter/example"
results="$out/results.tsv"
: > "$results"
export SLATE_HOME="$out/home"
failed=0
looks=(light dark de-DE text-1.5)

record() {
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" >> "$results"
  printf '  %-4s %-48s %-8s %s\n' "$3" "$1" "$2" "$4"
  [ "$3" = pass ] || failed=1
}

# The launch flags of each look. The time and zone come from slate.toml.
flags() {
  case "$1" in
    light) echo --appearance light --locale en-US ;;
    dark) echo --appearance dark --locale en-US ;;
    de-DE) echo --appearance light --locale de-DE ;;
    text-1.5) echo --appearance light --locale en-US --text-size 1.5 ;;
  esac
}

# The one test of a run: "status: what it saw", from report.json.
outcome() {
  python3 - "$1/report.json" <<'EOF'
import json, sys
r = json.load(open(sys.argv[1]))
tests = r["tests"]
if len(tests) != 1:
    print(f"{len(tests)} tests ran, not 1")
    sys.exit()
t = tests[0]
if t["status"] == "passed":
    print(f'passed: {t["name"]}, clock and window matched')
else:
    step = next((s for s in t["steps"] if s["index"] == t.get("failed_step")), None)
    where = f' at line {step["line"]} `{step["step"]}`' if step else ""
    print(f'{t["status"]}{where}: {t.get("problem", {}).get("message", "")[:200]}')
EOF
}

# Plays the suite's tests for one app in one look: a launch of its own each
# time. hello is launched by the drive; the Flutter example by connect.
play() {
  local app="$1" look="$2" run="$3" dir="$4"
  shift 4
  local to="$out/$run/$app-$look" look_flags
  read -ra look_flags <<< "$(flags "$look")"
  if [ "$app" = hello ]; then
    (cd "$dir" && "$slate" drive --out "$to" --steps looks.slate --tags hello --size 800x500 \
      --var look="$look" "${look_flags[@]}" "$@" -- "$hello") > "$out/logs/$run-$app-$look.log" 2>&1
  else
    "$slate" disconnect --as looks-ios > /dev/null 2>&1
    (cd "$dir" && "$slate" connect --simulator dev.slate.slateFlutterExample --device "$simulator" \
      --as looks-ios "${look_flags[@]}") > "$out/logs/$run-$app-$look-connect.log" 2>&1 || return 3
    (cd "$dir" && "$slate" drive --to looks-ios --out "$to" --steps looks.slate --tags flutter \
      --var look="$look" "$@") > "$out/logs/$run-$app-$look.log" 2>&1
    local rc=$?
    "$slate" disconnect --as looks-ios > /dev/null 2>&1
    return $rc
  fi
}

# Every look of one app, recorded first with --update, then twice.
prove_app() {
  local app="$1" look run rc
  if [ $update = 1 ]; then
    for look in "${looks[@]}"; do
      play "$app" "$look" update "$here" --update-baselines
      rc=$?
      [ $rc = 0 ] && record "recorded $look" "$app" pass "baselines/$(kit "$app")/$look.png" \
        || record "recorded $look" "$app" fail "exit $rc; see $out/logs/update-$app-$look.log"
    done
  fi
  for run in run1 run2; do
    for look in "${looks[@]}"; do
      play "$app" "$look" "$run" "$here"
      rc=$?
      if [ $rc = 3 ] && [ ! -d "$out/$run/$app-$look" ]; then
        record "$run: $look" "$app" fail "couldn't launch; see $out/logs/$run-$app-$look*.log"
        continue
      fi
      saw="$(outcome "$out/$run/$app-$look")"
      [ $rc = 0 ] && [ "${saw%%:*}" = passed ] && record "$run: $look" "$app" pass "$saw" \
        || record "$run: $look" "$app" fail "exit $rc, $saw"
    done
  done
}

kit() { [ "$1" = hello ] && echo gpui-macos || echo flutter-ios; }

# No two looks of an app draw the same picture, so each look's flags changed
# what the app drew.
looks_differ() {
  local app="$1" dir a b same=""
  dir="$here/baselines/$(kit "$1")"
  for a in "${looks[@]}"; do
    for b in "${looks[@]}"; do
      [[ "$a" < "$b" ]] && cmp -s "$dir/$a.png" "$dir/$b.png" && same="$same $a=$b"
    done
  done
  [ -z "$same" ] && record "each look draws its own picture" "$app" pass "4 baselines, no two alike" \
    || record "each look draws its own picture" "$app" fail "the same picture:$same"
}

# A copy of the suite without the fixed time and the clock expect, played in
# the light look: it has to fail at the compare.
unfixed() {
  local app="$1" copy="$out/unfixed-suite"
  if [ ! -d "$copy" ]; then
    mkdir -p "$copy"
    cp -R "$here/baselines" "$here/data" "$copy/"
    grep -v -e '^time = ' -e '^zone = ' "$here/slate.toml" > "$copy/slate.toml"
    grep -v '^  expect text(#' "$here/looks.slate" > "$copy/looks.slate"
  fi
  play "$app" light unfixed "$copy"
  local rc=$?
  saw="$(outcome "$out/unfixed/$app-light")"
  [ $rc = 1 ] && [[ "$saw" == failed\ at\ line\ *\`compare\ * ]] \
    && record "without the fixed time the compare fails" "$app" pass "exit 1, $saw" \
    || record "without the fixed time the compare fails" "$app" fail "exit $rc, $saw"
}

echo "building"
(cd "$root" && cargo build --quiet --release -p slate-cli \
  && cargo build --quiet --release -p slate --example hello --features render) > "$out/logs/build.log" 2>&1 || {
  cat "$out/logs/build.log"
  exit 3
}

echo "the suite"
"$slate" check "$here/looks.slate" > "$out/logs/check.log" 2>&1
rc=$?
[ $rc = 0 ] && grep -q '(2 tests,' "$out/logs/check.log" \
  && record "slate check reads the suite" all pass "$(head -1 "$out/logs/check.log")" \
  || record "slate check reads the suite" all fail "exit $rc: $(head -1 "$out/logs/check.log")"
grep -qw mask "$here/looks.slate" \
  && record "no mask in the suite" all fail "$(grep -nw mask "$here/looks.slate" | head -1)" \
  || record "no mask in the suite" all pass "each compare takes the whole window, tolerance 0"
grep -q '^time = "2026-03-14T09:26"$' "$here/slate.toml" && grep -q '^zone = "UTC"$' "$here/slate.toml" \
  && record "the suite fixes the clock" all pass "slate.toml: time 2026-03-14T09:26, zone UTC" \
  || record "the suite fixes the clock" all fail "slate.toml doesn't set time and zone"

echo "hello (release, macOS)"
prove_app hello
looks_differ hello
unfixed hello

if [ -n "$simulator" ]; then
  echo "slate_flutter example (iOS simulator $simulator)"
  trap '"$slate" disconnect --as looks-ios > /dev/null 2>&1' EXIT
  flutter="${FLUTTER:-flutter}"
  # simctl install can wait on an authorization prompt, and can say it failed
  # when the app went on: give it 60 s, then ask whether the app is there.
  if (cd "$example" && "$flutter" build ios --simulator --debug > "$out/logs/flutter-build.log" 2>&1) \
    && { perl -e 'alarm 60; exec @ARGV' xcrun simctl install "$simulator" \
          "$example/build/ios/iphonesimulator/Runner.app" > "$out/logs/install.log" 2>&1
        xcrun simctl get_app_container "$simulator" dev.slate.slateFlutterExample > /dev/null 2>&1; }; then
    prove_app flutter
    looks_differ flutter
    unfixed flutter
  else
    record "build and install" flutter fail "see $out/logs/flutter-build.log, install.log"
  fi
fi

"$slate" cleanup --all > /dev/null 2>&1
echo
echo "$(grep -c '	pass	' "$results") passed, $(grep -c '	fail	' "$results") failed: $results"
exit $failed
