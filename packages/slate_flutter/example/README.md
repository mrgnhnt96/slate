# slate_flutter_example

An app for `slate` to drive: it calls `SlateServer.start()` in `main` and gives each widget a `Semantics` identifier.

## Release build on an iOS simulator

Flutter builds only debug apps for the simulator. To test the release rules (no server without `SLATE_TOKEN`) on one, build the release app for iPhone and convert it:

```sh
scripts/ios-sim-release.sh --simulator <udid>   # from the repo root
```

It prints the path of the converted `Runner.app` and, with `--simulator`, installs it there (`booted` picks the booted one). Launch it like any other build, for example with `slate connect --simulator dev.slate.slateFlutterExample`. It needs an Apple silicon Mac and a simulator that runs arm64 apps, and uses `flutter`, or `$FLUTTER` when set.

The script builds this example unless told otherwise. To build another app, name its Flutter project and put its own build flags after `--`:

```sh
FLUTTER=~/.fvm/versions/3.47.4/bin/flutter scripts/ios-sim-release.sh \
  --project ~/apps/my_app --simulator booted -- --flavor dev --dart-define=API_URL=http://localhost:8080
```

When the app already has its own release build for iPhone, convert that instead with `--app path/to/Runner.app` (or an `.ipa`). Use the same Flutter version that built it. `--out DIR` sets where the converted app goes.

The script marks each binary in the app and its app extensions as built for the simulator, and adds `SlateSimMetal.framework`. That framework gives Impeller the simulator builds of the engine's shaders, and turns off framebuffer fetch. The script also sets `FLTEnableWideGamut` to false, because the simulator has no wide-gamut surfaces. The script's header says why each step is needed.
