#!/usr/bin/env bash
# Proves `slate env up` and `slate drive --env` on the Mac, with the GPUI
# hello example (docs/environments.md, "The Mac"):
#   - an env asking camera and microphone not-asked resets both with
#     `tccutil reset`;
#   - an env asking granted or denied reports them not applied (exit 4) and
#     stops `drive` before its first test;
#   - a second run whose record matches runs no tccutil at all;
#   - an env whose build isn't there, or whose device isn't the connection's,
#     stops.
#
# tccutil only knows a bundle id that LaunchServices does, and not one in a
# temp folder, so the example is wrapped in a throwaway app in ~/Applications
# and removed when the script ends. Needs the slate and hello builds:
#
#   cargo build -p slate-cli -p slate --example hello --features render
#   scripts/prove-env-mac.sh [--out DIR]
set -uo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
out=$(mktemp -d)
[[ ${1:-} == --out ]] && out=$2
mkdir -p "$out"
slate=$root/target/debug/slate
hello=$root/target/debug/examples/hello
id=dev.slate.env-proof
app=$HOME/Applications/SlateEnvProof.app
lsregister=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
export SLATE_HOME=$out/home
fails=0

cleanup() {
  "$slate" disconnect --as proof >/dev/null 2>&1
  "$lsregister" -u "$app" >/dev/null 2>&1
  rm -rf "$app"
}
trap cleanup EXIT

mkdir -p "$app/Contents/MacOS" "$out/proj" "$out/shim"
cp "$hello" "$app/Contents/MacOS/hello"
cat >"$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>$id</string>
<key>CFBundleName</key><string>SlateEnvProof</string>
<key>CFBundleExecutable</key><string>hello</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
PLIST
codesign -s - --force "$app" >/dev/null 2>&1
"$lsregister" -f "$app"

cat >"$out/proj/slate.toml" <<TOML
[env.unasked]
device = { mac = true }
app = "$id"
build = "$app/Contents/MacOS/hello"
permissions = { camera = "not-asked", microphone = "not-asked" }

[env.granted]
device = { mac = true }
app = "$id"
permissions = { camera = "granted", microphone = "denied" }

[env.no-build]
device = { mac = true }
app = "$id"
build = "$out/nothing/hello"
permissions = { camera = "not-asked" }

[env.phone]
device = { simulator = "iPhone 16" }
app = "$id"
permissions = { camera = "not-asked" }
TOML
printf 'test "noop" {\n  shot "start"\n}\n' >"$out/proj/t.slate"

# tccutil, logged.
printf '#!/bin/sh\necho "$*" >>%s/tccutil.log\nexec /usr/bin/tccutil "$@"\n' "$out" >"$out/shim/tccutil"
chmod +x "$out/shim/tccutil"
export PATH=$out/shim:$PATH

cd "$out/proj" || exit 1
say() { printf '\n$ %s\n' "$*"; }
# check <exit wanted> <text wanted> <command...>
check() {
  local code=$1 text=$2 got log
  shift 2
  say "$*"
  log=$("$@" 2>&1)
  got=$?
  printf '%s\n' "$log"
  if [[ $got != "$code" ]] || ! grep -qF -- "$text" <<<"$log"; then
    printf 'FAIL: wanted exit %s and "%s", got exit %s\n' "$code" "$text" "$got"
    fails=$((fails + 1))
  fi
}

"$slate" connect --mac --as proof -- "$app/Contents/MacOS/hello" || exit 3
: >"$out/tccutil.log"
check 0 "camera: not-asked (tccutil reset)" "$slate" env up --env unasked --to proof
check 0 "microphone: not-asked (tccutil reset)" "$slate" env up --env unasked --to proof
say "tccutil calls: the first run's two, none from the second"
cat "$out/tccutil.log"
if [[ $(wc -l <"$out/tccutil.log" | tr -d ' ') != 2 ]]; then
  echo "FAIL: wanted exactly 2 tccutil calls"
  fails=$((fails + 1))
fi
check 4 "camera: wanted granted, is not read: the Mac reaches not-asked only, through tccutil" \
  "$slate" env up --env granted --to proof
check 4 "so no test ran" "$slate" drive --steps t.slate --out "$out/run" --env granted --to proof
check 0 "1 passed" "$slate" drive --steps t.slate --out "$out/run" --env unasked --to proof
check 4 "isn't there: build the app first" "$slate" env up --env no-build --to proof
check 4 "the connection is to { mac = true }" "$slate" env up --env phone --to proof

echo
((fails == 0)) && echo "env on the Mac: all proved" || echo "env on the Mac: $fails failed"
exit $((fails != 0))
