#!/usr/bin/env bash
# Proves builds from anywhere, seeded instances, reuse and the agent
# commands, on an Android emulator or phone, an iOS simulator and this Mac:
#
#   - builds: every format, served from a local HTTP server, installs through
#     `slate install` and through an [env.<name>] build in slate.toml
#     (Android .apk .aab .apks .zip .tar.gz; simulator .app .ipa, an iPhone
#     .ipa converted, .zip .tar.gz; Mac .app .dmg .zip .tar.gz, and [app]
#     path). An unchanged download is reused with a HEAD and no GET; with
#     the server killed the cached copy is used, with its warning. A real
#     https release asset is fetched pinned by its SHA-256, kept when
#     unchanged, and refused when the pin doesn't match.
#   - slate env check passes the slate.toml above and exits 2 on a broken one.
#   - seeding: a seed folder on the instances' volume is cloned copy-on-write
#     (the disk's free space barely moves; a plain copy takes the seed's
#     size), and an instance seeds from a golden one, refused while it runs.
#   - reuse: the same settings reuse the instance, a changed size says what
#     differs and launches fresh, and slate cleanup quits an instance whose
#     record was deleted.
#   - agent commands: slate steps, help, explain, skill and capabilities each
#     with --json read by jq, and slate init-agents.
#
#   scripts/prove-builds.sh [--android SERIAL] [--simulator UDID] [--mac] [--out DIR]
#
# With none of --android, --simulator and --mac it does all three, on the
# only adb device and the booted simulator. The seeding, reuse and agent
# command parts run with --mac. It builds slate and the GPUI hello example
# with cargo, and the slate_flutter example with `flutter` (or $FLUTTER).
# .aab and .apks need bundletool: on the PATH, $SLATE_BUNDLETOOL, or else
# its jar is downloaded into target/slate-proof/tools. Everything slate keeps
# goes in DIR/home, not ~/.slate; the log is DIR/proof.log.
set -uo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/target/slate-proof/builds"
serial="" udid="" android=0 simulator=0 mac=0
while [ $# -gt 0 ]; do
  case "$1" in
    --android) android=1 serial="${2:-}"; shift ;;
    --simulator) simulator=1 udid="${2:-}"; shift ;;
    --mac) mac=1 ;;
    --out) out="$2"; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
if [ $((android + simulator + mac)) = 0 ]; then
  android=1 simulator=1 mac=1
fi
rm -rf "$out"
mkdir -p "$out/serve" "$out/work" "$out/proj"
out="$(cd "$out" && pwd)"
exec > >(tee "$out/proof.log") 2>&1

flutter="${FLUTTER:-flutter}"
export PATH="$PATH:${ANDROID_HOME:-$HOME/Library/Android/sdk}/platform-tools"
export SLATE_HOME="$out/home"
slate="$root/target/debug/slate"
hello="$root/target/debug/examples/hello"
example="$root/packages/slate_flutter/example"
package=dev.slate.slate_flutter_example
bundle=dev.slate.slateFlutterExample
mac_id=dev.slate.builds-proof
bundletool_version=1.18.3
bundletool_sha256=a099cfa1543f55593bc2ed16a70a7c67fe54b1747bb7301f37fdfd6d91028e29
fails=0 passes=0 server=""

cleanup() {
  [ -n "$server" ] && kill "$server" 2>/dev/null
  for name in droid sim mac; do "$slate" disconnect --as "$name" >/dev/null 2>&1; done
  "$slate" cleanup --all >/dev/null 2>&1
}
trap cleanup EXIT

say() { printf '\n$ %s\n' "$*"; }
section() { printf '\n=== %s\n' "$*"; }
pass() { passes=$((passes + 1)); }
fail() {
  printf 'FAIL: %s\n' "$*"
  fails=$((fails + 1))
}
# check <exit wanted> <text wanted> <command...>: runs it in $out/proj,
# keeps what it printed in $last.
check() {
  local code=$1 text=$2 got
  shift 2
  say "$*"
  last=$(cd "$out/proj" && "$@" 2>&1)
  got=$?
  printf '%s\n' "$last"
  if [[ $got != "$code" ]] || ! grep -qF -- "$text" <<<"$last"; then
    fail "wanted exit $code and \"$text\", got exit $got"
  else
    pass
  fi
}
# expect <what> <command...>: passes when the command does.
expect() {
  local what=$1
  shift
  if "$@"; then
    printf 'ok: %s\n' "$what"
    pass
  else
    fail "$what"
  fi
}
# json <command...> <jq filter>: the command's --json output read by jq.
json() {
  local filter="${*: -1}"
  set -- "${@:1:$#-1}"
  say "$* | jq '$filter'"
  if (cd "$out/proj" && "$@") | jq -e "$filter"; then
    pass
  else
    fail "$* didn't read as '$filter'"
  fi
}
gets() { grep -c "\"GET /$1 " "$out/http.log"; }

section "builds"
(cd "$root" && cargo build -q -p slate-cli --bin slate -p slate --example hello --features slate/render) || exit 3
if ((android + simulator)); then
  echo "building the slate_flutter example"
  (
    cd "$example" || exit 1
    if ((android)); then
      "$flutter" build apk --debug && "$flutter" build appbundle --debug || exit 1
    fi
    if ((simulator)); then
      "$flutter" build ios --simulator --debug && "$flutter" build ios --release --no-codesign || exit 1
    fi
  ) >"$out/flutter.log" 2>&1 || { echo "flutter build failed: $out/flutter.log"; exit 3; }
fi
if ((android)); then
  if ! command -v bundletool >/dev/null && [ -z "${SLATE_BUNDLETOOL:-}" ]; then
    jar="$root/target/slate-proof/tools/bundletool-all-$bundletool_version.jar"
    if [ ! -f "$jar" ]; then
      mkdir -p "$(dirname "$jar")"
      curl -fsSL -o "$jar.part" \
        "https://github.com/google/bundletool/releases/download/$bundletool_version/bundletool-all-$bundletool_version.jar" \
        && [ "$(shasum -a 256 "$jar.part" | cut -d' ' -f1)" = "$bundletool_sha256" ] && mv "$jar.part" "$jar" \
        || { echo "couldn't fetch bundletool $bundletool_version"; exit 3; }
    fi
    export SLATE_BUNDLETOOL="$jar"
  fi
  [ -n "$serial" ] || serial="$(adb devices | awk 'NR > 1 && $2 == "device" { print $1 }' | head -1)"
  [ -n "$serial" ] || { echo "no adb device"; exit 3; }
  apk="$example/build/app/outputs/flutter-apk/app-debug.apk"
  cp "$apk" "$out/serve/app.apk"
  cp "$example/build/app/outputs/bundle/debug/app-debug.aab" "$out/serve/app.aab"
  if [ -n "${SLATE_BUNDLETOOL:-}" ]; then bt=(java -jar "$SLATE_BUNDLETOOL"); else bt=(bundletool); fi
  "${bt[@]}" build-apks --bundle="$out/serve/app.aab" --output="$out/serve/app.apks" --mode=universal \
    --ks="$HOME/.android/debug.keystore" --ks-key-alias=androiddebugkey --ks-pass=pass:android \
    --key-pass=pass:android >/dev/null || exit 3
  mkdir -p "$out/work/android" && cp "$apk" "$out/work/android/app.apk"
  (cd "$out/work/android" && zip -q "$out/serve/app.zip" app.apk && tar czf "$out/serve/app.tar.gz" app.apk)
fi
if ((simulator)); then
  [ -n "$udid" ] || udid="$(xcrun simctl list devices booted -j | jq -r '[.devices[][] | select(.state == "Booted")][0].udid // empty')"
  [ -n "$udid" ] || { echo "no booted simulator"; exit 3; }
  sim_app="$example/build/ios/iphonesimulator/Runner.app"
  mkdir -p "$out/work/sim/Payload" "$out/work/iphone/Payload"
  cp -R "$sim_app" "$out/work/sim/Payload/"
  cp -R "$example/build/ios/iphoneos/Runner.app" "$out/work/iphone/Payload/"
  (cd "$out/work/sim" && zip -qry "$out/serve/Runner.ipa" Payload)
  (cd "$out/work/iphone" && zip -qry "$out/serve/Device.ipa" Payload)
  (cd "$out/work/sim/Payload" && zip -qry "$out/serve/Runner.zip" Runner.app && tar czf "$out/serve/Runner.tar.gz" Runner.app)
fi
if ((mac)); then
  mac_app="$out/work/Hello.app"
  mkdir -p "$mac_app/Contents/MacOS"
  cp "$hello" "$mac_app/Contents/MacOS/hello"
  cat >"$mac_app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>$mac_id</string>
<key>CFBundleName</key><string>Hello</string>
<key>CFBundleExecutable</key><string>hello</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
PLIST
  codesign -s - --force "$mac_app" >/dev/null 2>&1
  (cd "$out/work" && ditto -c -k --keepParent Hello.app "$out/serve/Hello.zip" && tar czf "$out/serve/Hello.tar.gz" Hello.app \
    && hdiutil create -quiet -srcfolder Hello.app -volname Hello -format UDZO "$out/serve/Hello.dmg")
fi
ls -l "$out/serve"

port="$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')"
python3 -m http.server "$port" --bind 127.0.0.1 --directory "$out/serve" >"$out/http.log" 2>&1 &
server=$!
url="http://127.0.0.1:$port"
for _ in $(seq 50); do curl -fsI "$url/" >/dev/null 2>&1 && break; sleep 0.1; done
echo "serving $out/serve on $url"

# The environments, one a format and device.
toml="$out/proj/slate.toml"
: >"$toml"
env_block() { printf '[env.%s]\ndevice = %s\napp = "%s"\nbuild = "%s"\n\n' "$@" >>"$toml"; }
if ((android)); then
  for format in apk aab apks zip tar.gz; do
    env_block "android-${format/./-}" "{ android = \"$serial\" }" "$package" "$url/app.$format"
  done
fi
if ((simulator)); then
  env_block sim-app "{ simulator = \"$udid\" }" "$bundle" "$sim_app"
  for build in Runner.ipa Device.ipa Runner.zip Runner.tar.gz; do
    name="${build/Runner./}" name="${name/Device./device-}"
    env_block "sim-${name/./-}" "{ simulator = \"$udid\" }" "$bundle" "$url/$build"
  done
fi
if ((mac)); then
  env_block mac-app "{ mac = true }" "$mac_id" "$mac_app"
  for format in dmg zip tar.gz; do
    env_block "mac-${format/./-}" "{ mac = true }" "$mac_id" "$url/Hello.$format"
  done
fi

if ((android)); then
  section "Android ($serial): slate install"
  for format in apk aab apks zip tar.gz; do
    adb -s "$serial" uninstall "$package" >/dev/null 2>&1
    check 0 "on $serial" "$slate" install --device "$serial" "$url/app.$format"
    expect "$package is installed" adb -s "$serial" shell pm path "$package"
  done
  section "Android ($serial): [env] build"
  check 0 "as \"droid\"" "$slate" connect --android "$package" --serial "$serial" --as droid
  for format in apk aab apks zip tar.gz; do
    adb -s "$serial" uninstall "$package" >/dev/null 2>&1
    check 0 "installed $SLATE_HOME/builds/" "$slate" env up --env "android-${format/./-}" --to droid
    expect "$package is installed" adb -s "$serial" shell pm path "$package"
  done
  say "the same build again: fetched with a HEAD, not installed again"
  check 0 "env android-tar-gz on" "$slate" env up --env android-tar-gz --to droid
  expect "nothing was installed" bash -c '! grep -q installed <<<"$1"' _ "$last"
fi

if ((simulator)); then
  section "simulator ($udid): slate install"
  for build in "$sim_app" "$url/Runner.ipa" "$url/Device.ipa" "$url/Runner.zip" "$url/Runner.tar.gz"; do
    xcrun simctl uninstall "$udid" "$bundle" >/dev/null 2>&1
    check 0 "on simulator $udid" "$slate" install --device "$udid" "$build"
    expect "$bundle is installed" xcrun simctl get_app_container "$udid" "$bundle" app
  done
  section "simulator: the iPhone build, converted, runs"
  xcrun simctl uninstall "$udid" "$bundle" >/dev/null 2>&1
  check 0 "for the simulator" "$slate" install --device "$udid" "$url/Device.ipa"
  installed="$(xcrun simctl get_app_container "$udid" "$bundle" app)"
  say "xcrun vtool -show-build $installed/Runner"
  xcrun vtool -show-build "$installed/Runner" | grep platform
  expect "the converted app is built for the simulator" \
    bash -c 'xcrun vtool -show-build "$1/Runner" | grep -q "platform IOSSIMULATOR"' _ "$installed"
  check 0 "flutter on ios, release" "$slate" connect --simulator "$bundle" --device "$udid" --as sim
  section "simulator ($udid): [env] build"
  for name in app ipa device-ipa zip tar-gz; do
    xcrun simctl uninstall "$udid" "$bundle" >/dev/null 2>&1
    check 0 "installed " "$slate" env up --env "sim-$name" --to sim
    expect "$bundle is installed" xcrun simctl get_app_container "$udid" "$bundle" app
  done
fi

if ((mac)); then
  section "Mac: slate install --mac"
  for build in "$mac_app" "$url/Hello.dmg" "$url/Hello.zip" "$url/Hello.tar.gz"; do
    check 0 "Hello.app/Contents/MacOS/hello" "$slate" install --mac "$build"
    expect "it prints an executable" test -x "$(tail -1 <<<"$last")"
  done
  section "Mac: [env] build"
  check 0 "as \"mac\"" "$slate" connect --mac --as mac -- "$mac_app/Contents/MacOS/hello"
  record="$SLATE_HOME/environments/mac/$mac_id.json"
  for name in app dmg zip tar-gz; do
    check 0 "env mac-$name on { mac = true }" "$slate" env up --env "mac-$name" --to mac
    say "jq .build $record"
    jq -c .build "$record"
    expect "the record's build is the app's executable" \
      bash -c '[ -x "$(jq -r .build.path "$1")" ] && [[ $(jq -r .build.path "$1") == */Hello.app/Contents/MacOS/hello ]]' _ "$record"
  done
  "$slate" disconnect --as mac >/dev/null
  section "Mac: [app] path"
  for format in dmg zip tar.gz; do
    printf '[app]\npath = "%s"\n' "$url/Hello.$format" >"$out/proj/app-$format.toml"
    check 0 "launched hello" "$slate" up --config "$out/proj/app-$format.toml"
    check 0 "quit hello" "$slate" cleanup
  done
fi

section "the cache: an unchanged download isn't fetched again"
for file in $(ls "$out/serve"); do
  heads="$(grep -c "\"HEAD /$file " "$out/http.log")"
  printf '%-14s %s GET, %s HEAD\n' "$file" "$(gets "$file")" "$heads"
  expect "$file was downloaded once" test "$(gets "$file")" -le 1
done

section "https: a release asset pinned by its SHA-256"
release="https://github.com/google/bundletool/releases/download/$bundletool_version/bundletool-all-$bundletool_version.jar"
check 0 "bundletool-all-$bundletool_version.jar" "$slate" build fetch "$release#sha256=$bundletool_sha256"
cached="$(tail -1 <<<"$last")"
expect "the cache records its SHA-256" \
  jq -e --arg sum "$bundletool_sha256" '.sha256 == $sum' "$(dirname "$cached")/.fetched.json"
inode="$(stat -f %i "$cached")"
check 0 "$cached" "$slate" build fetch "$release"
expect "the unchanged download was kept, not fetched again" test "$(stat -f %i "$cached")" = "$inode"
check 4 "it's pinned to" "$slate" build fetch "$release" --sha256 "$(printf '0%.0s' {1..64})"

section "slate env check, no device"
check 0 "0 problems" "$slate" env check
broken="$out/proj/broken/slate.toml"
mkdir -p "$(dirname "$broken")"
cat >"$broken" <<TOML
[env.bad-permission]
device = { mac = true }
app = "$mac_id"
permissions = { camera = "maybe" }

[env.no-build]
device = { android = "emulator-5554" }
app = "$package"
build = "$out/nothing/app.apk"

[env.plain-http]
device = { android = "emulator-5554" }
app = "$package"
build = "http://example.com/app.apk"
TOML
cat "$broken"
check 2 "isn't there" "$slate" env check "$broken"
for said in camera "http://example.com/app.apk"; do
  expect "it names $said" grep -qF -- "$said" <<<"$last"
done

section "offline: the server is killed"
kill "$server"
wait "$server" 2>/dev/null
server=""
expect "the server is gone" bash -c '! curl -fsI "$1/" >/dev/null 2>&1' _ "$url"
cached="using the cached copy $SLATE_HOME/builds/"
if ((android)); then
  adb -s "$serial" uninstall "$package" >/dev/null 2>&1
  check 0 "$cached" "$slate" install --device "$serial" "$url/app.apk"
  expect "$package is installed" adb -s "$serial" shell pm path "$package"
  adb -s "$serial" uninstall "$package" >/dev/null 2>&1
  check 0 "$cached" "$slate" env up --env android-aab --to droid
  expect "$package is installed" adb -s "$serial" shell pm path "$package"
fi
if ((simulator)); then
  xcrun simctl uninstall "$udid" "$bundle" >/dev/null 2>&1
  check 0 "$cached" "$slate" install --device "$udid" "$url/Device.ipa"
  expect "$bundle is installed" xcrun simctl get_app_container "$udid" "$bundle" app
fi
if ((mac)); then
  check 0 "$cached" "$slate" install --mac "$url/Hello.dmg"
  check 0 "$cached" "$slate" build fetch "$url/Hello.zip"
  check 3 "and there's no cached copy" "$slate" build fetch "$url/never-fetched.zip"
fi

if ((mac)); then
  section "seeding: copy-on-write"
  seed="$out/seed"
  mkdir -p "$seed"
  dd if=/dev/urandom of="$seed/blob" bs=1048576 count=1024 2>/dev/null
  echo "seeded" >"$seed/marker.txt"
  printf '[app]\npath = "%s"\nreuse = true\n\n[seed]\ndir = "%s"\n' "$hello" "$seed" >"$out/proj/seed.toml"
  free() { df -k "$out" | awk 'NR == 2 { print $4 }'; }
  say "the seed: $(du -sh "$seed" | cut -f1) in $seed, on the volume of $SLATE_HOME"
  before="$(free)"
  check 0 "seeded $SLATE_HOME/instances/" "$slate" up --config "$out/proj/seed.toml"
  cloned=$(((before - $(free)) / 1024))
  golden="$(sed -n 's/^slate: launched \([^ ]*\) on port.*/\1/p' <<<"$last")"
  data="$SLATE_HOME/instances/$golden.data"
  before="$(free)"
  mkdir -p "$out/plain" && cat "$seed/blob" >"$out/plain/blob"
  copied=$(((before - $(free)) / 1024))
  printf 'slate up, seeding the 1 GiB folder: %s MiB of free space used\n' "$cloned"
  printf 'cat, a plain copy of the same 1 GiB: %s MiB of free space used\n' "$copied"
  expect "the instance has the seed" cmp -s "$seed/marker.txt" "$data/marker.txt"
  expect "the clone used under 256 MiB" test "$cloned" -lt 256
  expect "the plain copy used over 768 MiB" test "$copied" -gt 768
  rm -rf "$out/plain"

  section "seeding: from a golden instance"
  echo "made by hand in the golden instance" >"$data/golden.txt"
  printf '[app]\npath = "%s"\nreuse = true\n\n[seed]\ninstance = "%s"\n' "$hello" "$golden" >"$out/proj/golden.toml"
  check 3 "golden instance $golden is running" "$slate" up --config "$out/proj/golden.toml"
  check 0 "quit $golden" "$slate" cleanup
  check 0 "from instance $golden" "$slate" up --config "$out/proj/golden.toml"
  copy="$(sed -n 's/^slate: launched \([^ ]*\) on port.*/\1/p' <<<"$last")"
  expect "$copy has the golden instance's data" \
    cmp -s "$data/golden.txt" "$SLATE_HOME/instances/$copy.data/golden.txt"
  check 0 "quit $copy" "$slate" cleanup --data

  section "reuse"
  printf '[app]\npath = "%s"\nreuse = true\nsize = "800x600"\n' "$hello" >"$out/proj/reuse.toml"
  check 0 "slate: launched" "$slate" up --config "$out/proj/reuse.toml"
  first="$(sed -n 's/^slate: launched \([^ ]*\) on port.*/\1/p' <<<"$last")"
  check 0 "slate: reusing $first" "$slate" up --config "$out/proj/reuse.toml"
  printf '[app]\npath = "%s"\nreuse = true\nsize = "1024x768"\n' "$hello" >"$out/proj/reuse.toml"
  check 0 "size was 800x600, now 1024x768; launching a fresh one" "$slate" up --config "$out/proj/reuse.toml"
  second="$(sed -n 's/^slate: launched \([^ ]*\) on port.*/\1/p' <<<"$last")"
  expect "a fresh instance was launched" test -n "$second" -a "$second" != "$first"
  pid="$(jq -r .pid "$SLATE_HOME/instances/$second.json")"
  expect "the first instance is left running" kill -0 "$(jq -r .pid "$SLATE_HOME/instances/$first.json")"

  section "slate cleanup quits a stray"
  say "rm $SLATE_HOME/instances/$second.json (pid $pid, still running)"
  rm "$SLATE_HOME/instances/$second.json"
  check 0 "quit a stray process of $second (pid $pid): it had no record" "$slate" cleanup
  expect "it quit the first instance too" grep -qF "quit $first" <<<"$last"
  sleep 0.5
  expect "pid $pid is gone" bash -c '! kill -0 "$1" 2>/dev/null' _ "$pid"
fi

section "agent commands"
json "$slate" steps --json 'length > 40 and all(.[]; .name and .runs)'
json "$slate" steps long press --json 'length > 0 and all(.[]; tostring | test("long|press"; "i"))'
json "$slate" help --json '.name == "slate" and (.commands | map(.name) | index("install"))'
json "$slate" help install --json '.args | map(.name) | index("sha256")'
json "$slate" explain 3 --json '.[0].name == "3" and (.[0].summary | length > 0)'
json "$slate" explain no_node --json '.[0].kind and .[0].summary'
check 2 "nothing is named" "$slate" explain zzz-not-a-topic
json "$slate" skill --json '.title and (.topics | length > 3) and (.text | length > 200)'
json "$slate" skill tests --json '.topic == "tests"'
json "$slate" capabilities --json 'length > 3 and all(.[]; .group and (.commands | length > 0))'
check 0 "slate skill" "$slate" init-agents --print
agents="$out/agents"
mkdir -p "$agents"
json "$slate" init-agents "$agents" --json 'length == 2'
expect "AGENTS.md has slate's block" grep -q "slate:begin" "$agents/AGENTS.md"
expect "CLAUDE.md has slate's block" grep -q "slate:begin" "$agents/CLAUDE.md"

echo
printf '%s passed, %s failed (devices: %s%s%s)\n' "$passes" "$fails" \
  "${serial:+android $serial }" "${udid:+simulator $udid }" "$( ((mac)) && echo mac)"
((fails == 0)) && echo "builds, seeds, reuse and agent commands: all proved" || echo "builds, seeds, reuse and agent commands: $fails failed"
exit $((fails != 0))
