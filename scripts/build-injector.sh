#!/usr/bin/env bash
# Builds slate's Android injector, crates/slate-cli/android/SlateInjector.java,
# into crates/slate-cli/android/slate-injector.dex, which slate embeds and
# pushes to the device. Run it after changing the Java source, and commit
# the dex with it.
#
# Needs a JDK (javac) and the Android SDK's build-tools (d8) and a platform
# (android.jar), found in $ANDROID_HOME, $ANDROID_SDK_ROOT or
# ~/Library/Android/sdk.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
dir="$root/crates/slate-cli/android"
sdk="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Library/Android/sdk}}"

d8="$(ls -d "$sdk"/build-tools/*/d8 2>/dev/null | sort -V | tail -1)"
jar="$(ls -d "$sdk"/platforms/android-*/android.jar 2>/dev/null | sort -V | tail -1)"
if [[ -z "$d8" || -z "$jar" ]]; then
  echo "build-injector: no d8 or android.jar under $sdk; install the SDK's build-tools and a platform" >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
javac -source 8 -target 8 -Xlint:-options -cp "$jar" -d "$work/classes" "$dir/SlateInjector.java"
"$d8" --min-api 21 --release --lib "$jar" --output "$work" "$work"/classes/*.class
cp "$work/classes.dex" "$dir/slate-injector.dex"
echo "built $dir/slate-injector.dex ($(wc -c < "$dir/slate-injector.dex" | tr -d ' ') bytes) with $(basename "$(dirname "$d8")") d8 and $(basename "$(dirname "$jar")")"
