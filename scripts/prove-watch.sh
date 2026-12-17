#!/usr/bin/env bash
# Proves `slate drive --watch` and `--failed` on the hello example built for
# release, run as slate.toml's app, and, with --simulator, on the
# slate_flutter example on that booted iOS simulator, over `slate connect`.
#
# Under --watch it touches the test file, the file it imports and slate.toml,
# and checks each save runs the tests once more, with the app left running.
# Then it seeds a failing row, runs, fixes it and checks --failed plays only
# that row, and that nothing is left to run after it.
#
# Each check writes one line to <out>/results.tsv: item, app, pass|fail, what
# it saw. Exits 1 when any check fails.
#
#   scripts/prove-watch.sh [--simulator UDID] [out-dir]
#
# The default out-dir is target/slate-proof/watch. The simulator must be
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
out="${1:-$root/target/slate-proof/watch}"
rm -rf "$out"
mkdir -p "$out/logs"
out="$(cd "$out" && pwd)"
slate="$root/target/release/slate"
hello="$root/target/release/examples/hello"
export SLATE_HOME="$out/home"
watcher=""
trap '[ -n "$watcher" ] && kill "$watcher" 2> /dev/null; "$slate" cleanup --all > /dev/null 2>&1' EXIT

failures=0
record() {
  printf '%s\t%s\t%s\t%s\n' "$1" "$2" "$3" "$4" | tee -a "$out/results.tsv"
  [ "$3" = pass ] || failures=$((failures + 1))
}

# The two files of a suite: the tests, and the function they import. $2 is
# what Bo's row expects the field to show: anything not typed fails it. The
# app is kept between runs, so the field still holds what earlier runs typed.
write_suite() {
  local dir="$1" sees="$2" field="$3"
  cat > "$dir/helpers.slate" <<SLATE
fn put(name) {
  type name into $field
}
SLATE
  cat > "$dir/watch.slate" <<SLATE
import "helpers.slate"

test "says \${row.who}" for row in [{who: "Ann", sees: "Ann"}, {who: "Bo", sees: "$sees"}] {
  put(row.who)
  expect text($field) contains row.sees
}

test "keeps the last" {
  put("Cy")
  expect text($field) contains "Cy"
}
SLATE
}

runs() { grep -c '^slate: watching ' "$1"; }

wait_runs() {
  for _ in $(seq 1 300); do
    [ "$(runs "$1")" -ge "$2" ] && return 0
    sleep 0.2
  done
  return 1
}

# The names in a run's report, with their status.
names() {
  python3 -c '
import json,sys
print(", ".join(t["name"] + " " + t["status"] for t in json.load(open(sys.argv[1]))["tests"]))' "$1/report.json"
}

# prove <app> <suite dir> <field> <command that prints the app's pid> <drive flags…>
prove() {
  local app="$1" dir="$2" field="$3" pid_of="$4"
  shift 4
  local log="$out/logs/$app-watch.log" n=1 first now file
  write_suite "$dir" "Bo" "$field"
  (cd "$dir" && exec "$slate" drive "$@" --watch --steps watch.slate --out "$out/$app-watched") > "$log" 2>&1 &
  watcher=$!
  if ! wait_runs "$log" 1; then
    record "watch: first run" "$app" fail "see $log"
    kill "$watcher"; watcher=""
    return
  fi
  grep -q '^3 passed' "$log" \
    && record "watch: first run" "$app" pass "3 passed" \
    || record "watch: first run" "$app" fail "see $log"
  first="$($pid_of)"
  for file in watch.slate helpers.slate slate.toml; do
    sleep 1
    touch "$dir/$file"
    n=$((n + 1))
    wait_runs "$log" "$n"
    # Long enough for a second run of the same save to show.
    sleep 5
    now="$(runs "$log")"
    [ "$now" = "$n" ] && grep -q "^slate: $file changed; running again" "$log" \
      && record "one save, one run: $file" "$app" pass "run $n, after touching $file" \
      || record "one save, one run: $file" "$app" fail "$now runs, expected $n: $log"
  done
  now="$($pid_of)"
  [ -n "$first" ] && [ "$first" = "$now" ] \
    && record "app kept between runs" "$app" pass "pid $first in all $n runs" \
    || record "app kept between runs" "$app" fail "pid $first, then $now"
  [ "$(grep -c '^3 passed' "$log")" = "$n" ] \
    && record "watch: every run passed" "$app" pass "$n runs, 3 passed each" \
    || record "watch: every run passed" "$app" fail "see $log"
  kill "$watcher"
  wait "$watcher" 2> /dev/null
  watcher=""

  write_suite "$dir" "Zed" "$field"
  (cd "$dir" && "$slate" drive "$@" --steps watch.slate --out "$out/$app-failed") > "$out/logs/$app-seeded.log" 2>&1
  local rc=$? saw
  saw="$(names "$out/$app-failed")"
  [ $rc = 1 ] && [ "$saw" = "says Ann passed, says Bo failed, keeps the last passed" ] \
    && record "seeded failure" "$app" pass "$saw" \
    || record "seeded failure" "$app" fail "exit $rc: $saw"

  write_suite "$dir" "Bo" "$field"
  (cd "$dir" && "$slate" drive "$@" --failed --steps watch.slate --out "$out/$app-failed") > "$out/logs/$app-failed.log" 2>&1
  rc=$?
  saw="$(names "$out/$app-failed")"
  [ $rc = 0 ] && [ "$saw" = "says Bo passed" ] \
    && record "--failed plays only the failed row" "$app" pass "$saw" \
    || record "--failed plays only the failed row" "$app" fail "exit $rc: $saw"

  (cd "$dir" && "$slate" drive "$@" --failed --steps watch.slate --out "$out/$app-failed") > "$out/logs/$app-none.log" 2>&1
  rc=$?
  saw="$(grep 'no test failed' "$out/logs/$app-none.log")"
  [ $rc = 0 ] && [ -n "$saw" ] \
    && record "--failed with none left" "$app" pass "$saw" \
    || record "--failed with none left" "$app" fail "exit $rc: see $out/logs/$app-none.log"
}

echo "building"
(cd "$root" && cargo build --quiet --release -p slate-cli \
  && cargo build --quiet --release -p slate --example hello) > "$out/logs/build.log" 2>&1 || {
  cat "$out/logs/build.log"
  exit 3
}

echo "hello (release, macOS)"
mkdir -p "$out/hello-suite"
printf '[app]\npath = "%s"\nsize = "800x500"\n' "$hello" > "$out/hello-suite/slate.toml"
hello_pid() { ps -axo pid=,command= | awk -v app="$hello" '$2 == app { printf "%s ", $1 }'; }
prove hello "$out/hello-suite" "#message" hello_pid

if [ -n "$simulator" ]; then
  echo "slate_flutter example (iOS simulator $simulator)"
  example="$root/packages/slate_flutter/example"
  bundle=dev.slate.slateFlutterExample
  # simctl install can wait on an authorization prompt, and can say it failed
  # when the app went on: give it 60 s, then ask whether the app is there.
  install_app() {
    perl -e 'alarm 60; exec @ARGV' xcrun simctl install "$simulator" \
      "$example/build/ios/iphonesimulator/Runner.app" > "$out/logs/install.log" 2>&1
    xcrun simctl get_app_container "$simulator" "$bundle" > /dev/null 2>&1
  }
  flutter="${FLUTTER:-flutter}"
  if (cd "$example" && "$flutter" build ios --simulator --debug > "$out/logs/flutter-build.log" 2>&1) \
    && install_app \
    && "$slate" connect --simulator "$bundle" --device "$simulator" --as watch-ios > "$out/logs/connect.log" 2>&1; then
    mkdir -p "$out/flutter-suite"
    printf '[timeouts]\nwait = 1000\n' > "$out/flutter-suite/slate.toml"
    flutter_pid() {
      xcrun simctl spawn "$simulator" launchctl list | awk -v app="$bundle" 'index($3, app) { print $1 }'
    }
    prove flutter "$out/flutter-suite" "#name" flutter_pid --to watch-ios
    "$slate" disconnect --as watch-ios > /dev/null 2>&1
    xcrun simctl terminate "$simulator" "$bundle" > /dev/null 2>&1
  else
    record "build, install and connect" flutter fail "see $out/logs/flutter-build.log, install.log, connect.log"
  fi
fi

echo "$failures failed; results in $out/results.tsv"
[ "$failures" = 0 ]
