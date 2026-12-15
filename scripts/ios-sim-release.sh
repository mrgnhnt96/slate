#!/usr/bin/env bash
# Builds the slate_flutter example in release and turns it into an app an
# arm64 iOS simulator runs, which Flutter itself refuses to build. Prints the
# app's path.
#
#   scripts/ios-sim-release.sh [--simulator UDID|booted] [--out DIR]
#
# --simulator checks that simulator runs arm64 and installs the app on it.
# The app goes in DIR/Runner.app (default:
# packages/slate_flutter/example/build/ios/simulator-release). It uses
# `flutter` (or $FLUTTER), and needs an Apple silicon Mac: Flutter's release
# engine for iPhone is arm64 only.
#
# How: `flutter build ios --release --no-codesign` makes the iPhone app. Each
# Mach-O file in it is relabelled for the simulator (`vtool
# -set-build-version iossim`); arm64 code runs on both unchanged. Two things
# the simulator's Metal can't do are then worked around:
#   - Impeller's shader libraries in the engine are compiled for iPhone
#     GPUs. SlateSimMetal.framework (scripts/ios-sim-release/sim_metal.m),
#     which Runner is made to load, swaps in the simulator builds from the
#     same engine's simulator slice and turns off framebuffer fetch.
#   - Wide-gamut (XR10) surfaces: Info.plist sets FLTEnableWideGamut to false.
# The engine's own simulator slice can't be used instead: even in
# ios-release it's a JIT engine, which can't run release (AOT) Dart code.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
helpers="$root/scripts/ios-sim-release"
example="$root/packages/slate_flutter/example"
out="$example/build/ios/simulator-release"
device=""
while [ $# -gt 0 ]; do
  case "$1" in
    --simulator) device="${2:?--simulator needs a UDID or booted}"; shift ;;
    --out) out="${2:?--out needs a folder}"; shift ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
flutter="${FLUTTER:-flutter}"

fail() {
  echo "ios-sim-release: $*" >&2
  exit 1
}

# hw.optional.arm64 is 1 on Apple silicon, under Rosetta too.
[ "$(sysctl -n hw.optional.arm64 2> /dev/null || echo 0)" = 1 ] \
  || fail "this Mac is Intel: Flutter's release engine for iPhone is arm64 only, so only an Apple silicon Mac's simulator can run it"

# The simulator's runtime must run arm64 apps.
if [ -n "$device" ]; then
  arm64="$(xcrun simctl list -j devices runtimes | python3 -c '
import json, sys
wanted = sys.argv[1]
data = json.load(sys.stdin)
archs = {r["identifier"]: r.get("supportedArchitectures", []) for r in data["runtimes"]}
for runtime, devices in data["devices"].items():
    for device in devices:
        if device["udid"] == wanted or (wanted == "booted" and device["state"] == "Booted"):
            print(device["name"], "yes" if "arm64" in archs.get(runtime, []) else "no")
            sys.exit()
print("missing")' "$device")"
  case "$arm64" in
    missing) fail "no simulator $device (booted means one that's booted)" ;;
    *" no") fail "simulator ${arm64% no} ($device) runs no arm64 apps: pick one with a newer iOS runtime" ;;
  esac
fi

log="$(mktemp -t ios-sim-release)"
echo "building the example for iPhone in release (log: $log)" >&2
(cd "$example" && "$flutter" build ios --release --no-codesign > "$log" 2>&1) \
  || { tail -20 "$log" >&2; fail "flutter build ios --release failed: $log"; }

flutter_root="$(sed -n 's/^FLUTTER_ROOT=//p' "$example/ios/Flutter/Generated.xcconfig")"
engine="$flutter_root/bin/cache/artifacts/engine/ios-release/Flutter.xcframework"
simulator_engine="$engine/ios-arm64_x86_64-simulator/Flutter.framework/Flutter"
[ -f "$simulator_engine" ] || fail "no simulator slice in $engine"

mkdir -p "$out"
app="$(cd "$out" && pwd)/Runner.app"
rm -rf "$app"
cp -R "$example/build/ios/iphoneos/Runner.app" "$app"
rm -rf "$app/_CodeSignature" "$app/embedded.mobileprovision" "$app"/Frameworks/*.framework/_CodeSignature
work="$(mktemp -d -t ios-sim-release)"
trap 'rm -rf "$work"' EXIT

# Each Mach-O file relabelled for the simulator, keeping its minimum iOS.
sdk="$(xcrun --sdk iphonesimulator --show-sdk-version)"
for binary in "$app/Runner" "$app"/Frameworks/*.framework/*; do
  [ -f "$binary" ] || continue
  case "$(file -b "$binary")" in Mach-O*) ;; *) continue ;; esac
  minos="$(xcrun vtool -show-build "$binary" | awk '$1 == "minos" { print $2; exit }')"
  xcrun vtool -set-build-version iossim "${minos:-15.0}" "$sdk" -replace -output "$work/relabelled" "$binary" 2> /dev/null
  mv "$work/relabelled" "$binary"
  codesign --remove-signature "$binary"
done

# The shim, next to the engine's simulator shader libraries.
shim="$app/Frameworks/SlateSimMetal.framework"
mkdir -p "$shim"
lipo -thin arm64 "$simulator_engine" -output "$work/simulator-engine"
python3 "$helpers/metallibs.py" "$app/Frameworks/Flutter.framework/Flutter" "$work/simulator-engine" "$shim" > /dev/null \
  || fail "couldn't pair the engine's shader libraries"
xcrun --sdk iphonesimulator clang -target "arm64-apple-ios15.0-simulator" -fobjc-arc -dynamiclib \
  -framework Foundation -framework Metal \
  -install_name @rpath/SlateSimMetal.framework/SlateSimMetal \
  -o "$shim/SlateSimMetal" "$helpers/sim_metal.m"
plutil -create xml1 "$shim/Info.plist"
for pair in CFBundleExecutable=SlateSimMetal CFBundleIdentifier=dev.slate.SlateSimMetal \
  CFBundleName=SlateSimMetal CFBundlePackageType=FMWK CFBundleShortVersionString=1.0 CFBundleVersion=1; do
  plutil -insert "${pair%%=*}" -string "${pair#*=}" "$shim/Info.plist"
done
python3 "$helpers/add_dylib.py" "$app/Runner" @rpath/SlateSimMetal.framework/SlateSimMetal

plutil -replace FLTEnableWideGamut -bool NO "$app/Info.plist"

for framework in "$app"/Frameworks/*.framework; do
  codesign --force --sign - "$framework" 2> /dev/null
done
codesign --force --sign - "$app" 2> /dev/null

if [ -n "$device" ]; then
  xcrun simctl install "$device" "$app"
  echo "installed on $device" >&2
fi
echo "$app"
