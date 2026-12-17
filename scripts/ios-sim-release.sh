#!/usr/bin/env bash
# Builds a Flutter app in release and turns it into an app an arm64 iOS
# simulator runs, which Flutter itself refuses to build. Prints the app's
# path.
#
#   scripts/ios-sim-release.sh [--project DIR | --app PATH] [--simulator UDID|booted]
#                              [--out DIR] [-- BUILD_ARGS...]
#
# --project picks the Flutter app to build (default: slate's
# packages/slate_flutter/example). BUILD_ARGS go after `flutter build ios
# --release --no-codesign`, for an app that needs --dart-define, --flavor or
# --target. --app converts an iPhone release build made some other way (a
# Runner.app, or an .ipa) instead of building one; it must come from the same
# Flutter as $FLUTTER, or, with --project too, the one that project last built
# with. --simulator checks that simulator runs arm64 and installs the app on
# it. The app goes in DIR (default: build/ios/simulator-release in the
# project, or next to the --app). It uses `flutter` (or $FLUTTER), and needs
# an Apple silicon Mac: Flutter's release engine for iPhone is arm64 only.
#
# How: `flutter build ios --release --no-codesign` makes the iPhone app. Each
# Mach-O file in it and in its app extensions (PlugIns and Extensions) is
# relabelled for the simulator (`vtool -set-build-version iossim`); arm64
# code runs on both unchanged. In a Flutter app (one with
# Frameworks/Flutter.framework), two things the simulator's Metal can't do
# are then worked around; any other app is only relabelled and re-signed:
#   - Impeller's shader libraries in the engine are compiled for iPhone
#     GPUs. SlateSimMetal.framework (scripts/ios-sim-release/sim_metal.m),
#     which the app is made to load, swaps in the simulator builds from the
#     same engine's simulator slice and turns off framebuffer fetch.
#   - Wide-gamut (XR10) surfaces: Info.plist sets FLTEnableWideGamut to false.
# The engine's own simulator slice can't be used instead: even in
# ios-release it's a JIT engine, which can't run release (AOT) Dart code.
# Everything is signed ad hoc. The app and its extensions get only an
# application identifier and a keychain group of their own (team prefix
# SLATESIMUL), so the keychain works. They go in a __TEXT,__entitlements
# section (scripts/ios-sim-release/add_entitlements.py), as in Xcode's
# simulator builds: the simulator won't launch an app whose ad-hoc signature
# carries entitlements. App groups, shared keychain groups and capabilities
# like FinanceKit act as they do in an unsigned app.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
root="$(cd "$here/.." && pwd)"
helpers="$here/ios-sim-release"
project=""
prebuilt=""
out=""
device=""
build_args=()
while [ $# -gt 0 ]; do
  case "$1" in
    --project) project="${2:?--project needs a Flutter app folder}"; shift ;;
    --app) prebuilt="${2:?--app needs a Runner.app or .ipa}"; shift ;;
    --simulator) device="${2:?--simulator needs a UDID or booted}"; shift ;;
    --out) out="${2:?--out needs a folder}"; shift ;;
    --) shift; build_args=("$@"); break ;;
    *) echo "unknown argument $1" >&2; exit 2 ;;
  esac
  shift
done
flutter="${FLUTTER:-flutter}"

fail() {
  echo "ios-sim-release: $*" >&2
  exit 1
}

[ -z "$prebuilt" ] || [ ${#build_args[@]} -eq 0 ] \
  || fail "--app converts a build that's made already, so it takes no build arguments"
if [ -n "$project" ]; then
  [ -f "$project/pubspec.yaml" ] || fail "$project has no pubspec.yaml: --project needs a Flutter app folder"
  project="$(cd "$project" && pwd)"
elif [ -z "$prebuilt" ]; then
  project="$root/packages/slate_flutter/example"
fi
if [ -n "$prebuilt" ]; then
  [ -e "$prebuilt" ] || fail "no $prebuilt"
  prebuilt="$(cd "$(dirname "$prebuilt")" && pwd)/$(basename "$prebuilt")"
fi
if [ -z "$out" ] && [ -n "$prebuilt" ]; then
  out="$(dirname "$prebuilt")/simulator-release"
elif [ -z "$out" ]; then
  out="$project/build/ios/simulator-release"
fi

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

work="$(mktemp -d -t ios-sim-release)"
trap 'rm -rf "$work"' EXIT

if [ -n "$prebuilt" ]; then
  case "$prebuilt" in
    *.ipa)
      ditto -x -k "$prebuilt" "$work/ipa" || fail "couldn't unzip $prebuilt"
      built="$(find "$work/ipa/Payload" -maxdepth 1 -name '*.app' | head -1)"
      [ -n "$built" ] || fail "$prebuilt has no Payload/*.app"
      ;;
    *) built="$prebuilt" ;;
  esac
  [ -f "$built/Info.plist" ] || fail "$prebuilt isn't an app: it has no Info.plist"
else
  log="$(mktemp -t ios-sim-release)"
  echo "building $project for iPhone in release (log: $log)" >&2
  (cd "$project" && "$flutter" build ios --release --no-codesign ${build_args[@]+"${build_args[@]}"} > "$log" 2>&1) \
    || { tail -20 "$log" >&2; fail "flutter build ios --release failed: $log"; }
  # Flutter ends with "✓ Built build/ios/iphoneos/<name>.app (25.3MB)".
  built="$(sed -n 's/.*Built \(.*\.app\) (.*/\1/p' "$log" | tail -1)"
  case "$built" in /*) ;; ?*) built="$project/$built" ;; *) built="$project/build/ios/iphoneos/Runner.app" ;; esac
fi
platform="$(plutil -extract CFBundleSupportedPlatforms.0 raw -o - "$built/Info.plist" 2> /dev/null || true)"
[ "$platform" = iPhoneOS ] || fail "$built is built for ${platform:-no platform}, not iPhoneOS: give it an iPhone release build"
executable="$(plutil -extract CFBundleExecutable raw -o - "$built/Info.plist")"

# Only a Flutter app gets the engine's shaders and the wide-gamut setting;
# any other app is relabelled and signed ad hoc, nothing more.
is_flutter=""
[ -d "$built/Frameworks/Flutter.framework" ] && is_flutter=1

# The engine the app was built with: the project's, or $FLUTTER's for --app.
if [ -n "$is_flutter" ]; then
  if [ -n "$project" ] && [ -f "$project/ios/Flutter/Generated.xcconfig" ]; then
    flutter_root="$(sed -n 's/^FLUTTER_ROOT=//p' "$project/ios/Flutter/Generated.xcconfig")"
  else
    flutter_root="$("$flutter" --version --machine | python3 -c 'import json, sys; print(json.load(sys.stdin)["flutterRoot"])')" \
      || fail "couldn't ask $flutter where it lives: a Flutter app is converted with the Flutter that built it (set \$FLUTTER)"
  fi
  engine="$flutter_root/bin/cache/artifacts/engine/ios-release/Flutter.xcframework"
  simulator_engine="$engine/ios-arm64_x86_64-simulator/Flutter.framework/Flutter"
  [ -f "$simulator_engine" ] || fail "no simulator slice in $engine (run $flutter precache --ios)"
fi

mkdir -p "$out"
app="$(cd "$out" && pwd)/$(basename "$built")"
rm -rf "$app"
cp -R "$built" "$app"
find "$app" \( -name _CodeSignature -o -name embedded.mobileprovision \) -prune -exec rm -rf {} +

# Each Mach-O file relabelled for the simulator, keeping its minimum iOS.
sdk="$(xcrun --sdk iphonesimulator --show-sdk-version)"
for binary in "$app/$executable" "$app"/Frameworks/*.framework/* "$app"/PlugIns/*.appex/* "$app"/Extensions/*.appex/* \
  "$app"/PlugIns/*.appex/Frameworks/*.framework/* "$app"/Frameworks/*.dylib; do
  [ -f "$binary" ] || continue
  case "$(file -b "$binary")" in Mach-O*) ;; *) continue ;; esac
  minos="$(xcrun vtool -show-build "$binary" | awk '$1 == "minos" { print $2; exit }')"
  xcrun vtool -set-build-version iossim "${minos:-15.0}" "$sdk" -replace -output "$work/relabelled" "$binary" 2> /dev/null
  mv "$work/relabelled" "$binary"
  codesign --remove-signature "$binary"
done

if [ -n "$is_flutter" ]; then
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
  python3 "$helpers/add_dylib.py" "$app/$executable" @rpath/SlateSimMetal.framework/SlateSimMetal

  plutil -replace FLTEnableWideGamut -bool NO "$app/Info.plist"
fi

for bundle in "$app"/Frameworks/*.framework "$app"/Frameworks/*.dylib "$app"/PlugIns/*.appex/Frameworks/*.framework; do
  [ -e "$bundle" ] || continue
  codesign --force --sign - "$bundle" 2> /dev/null
done
# The app and its extensions get an application identifier and their own
# keychain group, which is all the simulator's keychain asks of them: with
# no entitlements at all, every keychain call fails with -34018.
for bundle in "$app"/PlugIns/*.appex "$app"/Extensions/*.appex "$app"; do
  [ -e "$bundle" ] || continue
  identifier="SLATESIMUL.$(plutil -extract CFBundleIdentifier raw -o - "$bundle/Info.plist")"
  plutil -create xml1 "$work/entitlements.plist"
  plutil -insert application-identifier -string "$identifier" "$work/entitlements.plist"
  plutil -insert keychain-access-groups -array "$work/entitlements.plist"
  plutil -insert keychain-access-groups.0 -string "$identifier" "$work/entitlements.plist"
  python3 "$helpers/add_entitlements.py" "$bundle/$(plutil -extract CFBundleExecutable raw -o - "$bundle/Info.plist")" \
    "$work/entitlements.plist" || fail "couldn't give $(basename "$bundle") its entitlements"
  codesign --force --sign - "$bundle" 2> /dev/null
done

if [ -n "$device" ]; then
  xcrun simctl install "$device" "$app"
  echo "installed on $device" >&2
fi
echo "$app"
