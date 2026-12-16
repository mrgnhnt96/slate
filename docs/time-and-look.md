# Time and look in tests

The rules for fixing the app's clock and choosing its look for a test: the time and time zone, light or dark, the accent colour, the text size and the language. A run sets them in `slate.toml`, a `.slate` file's `app` block or flags. Slate launches the app with them, the app takes them, and screenshot baselines then match exactly from run to run, with no mask over the clock. One suite can then be run in each look.

`slate.toml`, app blocks and flags take the settings, Slate launches the app with them, and a GPUI app takes them through the `slate` crate and a Flutter app through `slate_flutter`, each reporting them in its `look`. The rest isn't built yet: this page is the spec that work builds to, in which a run stops when the app can't take one, and baselines go in a folder per look. Where this page and the code disagree, one of them is a bug.

**Contents:** [The settings](#the-settings) · [Where they go](#where-they-go) · [How they reach the app](#how-they-reach-the-app) · [The clock](#the-clock) · [A GPUI app](#a-gpui-app) · [A Flutter app](#a-flutter-app) · [What the app reports](#what-the-app-reports) · [When the app can't take one](#when-the-app-cant-take-one) · [Baselines for each look](#baselines-for-each-look) · [What Slate never does](#what-slate-never-does)

## The settings

Each setting is left as the device has it unless the run sets it.

| Key | Takes | What the app sees |
| --- | --- | --- |
| `time` | A date and time without an offset: `2026-03-14T09:26` or `2026-03-14T09:26:30` | The clock reads this time and stays on it for the whole launch. It's the time the app shows: read in `zone` when that's set, else in the device's own zone. See [the clock](#the-clock). |
| `zone` | A time zone's IANA name: `Europe/Berlin`, `America/New_York`, `UTC` | The app's local time zone, so offsets and zone names it prints are this zone's too. |
| `appearance` | `light` or `dark` | The system's light or dark setting. |
| `accent` | A colour as `#rrggbb`: `#1e88e5` | The accent colour, for an app that has one to set. |
| `text_size` | A scale from `0.5` to `3`: `1.5` is half as large again | The system's text size, as a scale of the default (`1`). |
| `locale` | A BCP 47 language tag: `de-DE`, `fr`, `ar-EG` | The system's language and region, the only one in its list of preferred languages. |

- `time` with an offset or a `Z` (`2026-03-14T09:26:00+01:00`) is refused: `time takes the time the app shows, without an offset; set the zone with zone`. Fractions of a second are refused too.
- A `time` that doesn't exist in its zone, in the hour skipped when the clocks go forward, is refused and says so. A `time` that comes twice, in the hour repeated when they go back, is the first of the two.
- A `zone` the Mac's time zone database doesn't know is refused, naming it.
- A `locale` written with `_` (`de_DE`) is refused, with the `-` form offered. A tag the app has no translation for is still taken: the app shows the language it falls back to, as it would on a device set to that language.
- A right-to-left `locale` such as `ar-EG` turns the layout of an app that follows the language, as the device would.

## Where they go

The keys are the same in all three places. Each setting comes from the first of: the command's flag, the `.slate` file's `app` block, then `slate.toml`, the same order as the [other app settings](../README.md#a-project-file-app-instances-and-parallel-runs).

In `slate.toml`, under `[app]`. `time` can be TOML's own local date and time, or a string:

```toml
[app]
path = "target/debug/my-app"
time = 2026-03-14T09:26:00
zone = "Europe/Berlin"
appearance = "dark"
accent = "#1e88e5"
text_size = 1.5
locale = "de-DE"
```

In a `.slate` file's `app` block, one line each, without quotes:

```text
app {
  run "target/release/examples/hello"
  time 2026-03-14T09:26
  zone Europe/Berlin
  appearance dark
  accent #1e88e5
  text_size 1.5
  locale de-DE
}
```

As flags: `--time`, `--zone`, `--appearance`, `--accent`, `--text-size` and `--locale`, on each command that launches the app: `slate shoot`, `slate drive` (with an app after `--` or slate.toml's app), `slate up` and `slate connect`.

```sh
slate drive --steps tests/ --out run-dark --appearance dark --time 2026-03-14T09:26
slate connect --simulator com.example.app --as sim --locale de-DE --text-size 1.5
```

- `slate connect` takes the flags, then the keys in the `[app]` of the nearest `slate.toml` in the current folder or above, or of the one `--config` names, a flag `slate connect` gains with these settings. It reads only these keys there. The app keeps the look it was launched with for as long as the connection lasts.
- `slate drive --to` launches nothing, so the look is the connection's. Flags and keys there say what the run expects: when the app reports another value, the run stops before the first test, as [below](#when-the-app-cant-take-one) says.
- Instances launched for one look are reused only by runs that ask for the same look. A run that asks for another launches its own.
- `slate config` prints each setting and where it came from.

## How they reach the app

slate sends each setting the run sets as a launch value, by the same channel as the [launch token](protocol.md#where-the-app-reads-the-token-and-port). Every value is a string, written as in `slate.toml`:

| Setting | Launch value |
| --- | --- |
| `time` | `SLATE_TIME=2026-03-14T09:26:00` (seconds always written) |
| `zone` | `SLATE_ZONE=Europe/Berlin`, and `TZ=Europe/Berlin` where slate sets the process's environment |
| `appearance` | `SLATE_APPEARANCE=dark` |
| `accent` | `SLATE_ACCENT=#1e88e5` |
| `text_size` | `SLATE_TEXT_SIZE=1.5` |
| `locale` | `SLATE_LOCALE=de-DE` |

| Platform | Carried as |
| --- | --- |
| macOS (GPUI) | The process's environment, beside `SLATE_TOKEN`. `TZ` too. |
| iOS simulator | `SIMCTL_CHILD_SLATE_…` on `xcrun simctl launch`. `SIMCTL_CHILD_TZ` too. |
| iOS device | The `-e` object of `xcrun devicectl device process launch`. `TZ` too. |
| Android | String extras on `am start`: `--es SLATE_TIME 2026-03-14T09:26:00`. `adb shell` runs the command through the device's shell, where a word starting with `#` begins a comment, so slate quotes each extra's value for it: `--es SLATE_ACCENT '#1e88e5'`. No `TZ`: the app sets its zone itself. |

A setting the run leaves alone isn't sent, and the app leaves it as the device has it.

The app takes these values only when Slate is on for that launch: a GPUI app launched under `SLATE=1` or with a launch token (so a window `--shown` takes them too), and a Flutter app whose [server turns on](protocol.md#when-the-server-turns-on), so always in a debug build, and in a profile or release build only when it was launched with a token. A Flutter release build launched any other way ignores them.

On Android any app on the phone can launch another with extras. One that launches this app with a token and look values can make it show a wrong time or look for that launch, and nothing more: it gets no data, and the server still refuses every connection that doesn't come from `adb`.

## The clock

The fixed time doesn't move. Every read of the clock gives the same time for the whole launch, so a test that waits a minute still sees `09:26`, and no shot changes because a second ticked over.

- The clock is the time of day the app shows, not a timer. Animations, timeouts and settling run on the system's monotonic time and aren't touched. Measure how long something takes with `Instant` in Rust or `Stopwatch` in Dart, never by subtracting two readings of the clock, which are always equal.
- Without `zone`, `time` is read in the device's own time zone, so the app shows `09:26` on any Mac or phone, but a zone name or offset it prints is the device's. With `zone`, those are the zone's too.
- Only reads that go through Slate's clock see the fixed time: `slate::clock` in a GPUI app, `package:clock`'s `clock` in a Flutter app. A view that reads the system time itself (`SystemTime::now()`, `chrono::Local::now()`, `DateTime.now()`) still shows the real time. Slate can't see which an app does, so a missed read shows up as a baseline that doesn't match on the next run. Running a suite twice against the same baselines, as [`scripts/prove-looks.sh`](../scripts/prove-looks.sh) does, finds them.

## A GPUI app

A GPUI app takes the settings through the `slate` crate, when slate launched it: under `SLATE=1` or with a launch token. Slate applies three of them itself, and the app applies the three GPUI has no system setting for.

| Setting | Who applies it, and how |
| --- | --- |
| `time` | The app reads the time with `slate::clock::now()`, a `SystemTime`: the fixed time under Slate, `SystemTime::now()` otherwise. `slate::clock::today()` gives that time's date in the app's zone. |
| `zone` | slate launches the app with `TZ`, so `chrono::Local` and anything else that asks the system for the local zone gets it. `slate::clock::zone()` gives its name, `Option<&'static str>`. |
| `appearance` | Slate forces the app's appearance before the app's first window opens: `slate::application()` and `slate::hidden()` set it, as `App::set_window_appearance` does. An app that builds its `Application` without either doesn't take `appearance`. `Window::appearance()` and `App::window_appearance()` report it, so an app that follows the system, such as one that calls gpui-kit's `Theme::sync_system_appearance`, follows it. |
| `accent` | The app, in a handler: `slate::look::on_accent(cx, \|accent, window, cx\| …)`, with the colour as `0xrrggbb`, a `u32` for `rgb()`. |
| `text_size` | The app, in a handler: `slate::look::on_text_size(cx, \|scale, window, cx\| …)`, with the scale as an `f32`. |
| `locale` | The app, in a handler: `slate::look::on_locale(cx, \|locale, window, cx\| …)`, with the tag as a `&str`. |

The app registers each handler before it calls `slate::attach`, which calls each one once, for the main window, before the window's first frame. A handler registered after `attach` isn't called, and its setting counts as not taken. Registering a handler is how the app says it takes that setting: a run that sets one the app has no handler for stops, as [below](#when-the-app-cant-take-one) says.

```rust
use gpui_kit::component::{self, Theme};

slate::application().run(|cx| {
    component::init(cx);
    slate::look::on_accent(cx, |accent, _, cx| Theme::global_mut(cx).accent = rgb(accent).into());
    slate::look::on_text_size(cx, |scale, window, _| window.set_rem_size(window.rem_size() * scale));
    slate::look::on_locale(cx, |locale, _, _| component::set_locale(locale));
    let options = slate::window_options(options, cx);
    cx.open_window(options, |window, cx| {
        slate::attach(window, cx);
        cx.new(|cx| MainWindow::new(window, cx))
    })?;
    slate::activate(cx);
});
```

A view that shows the time reads it from the clock:

```rust
let stamp = chrono::DateTime::<chrono::Local>::from(slate::clock::now()).format("%H:%M");
```

`slate::look()` gives every setting this launch was given, each an `Option`, for an app that needs one elsewhere. When slate didn't launch the app every one is `None`, `slate::clock::now()` is the system time and no handler is called.

## A Flutter app

A Flutter app takes the settings when it starts through `SlateServer.runApp` in place of `runApp`:

```dart
import 'package:slate_flutter/slate_flutter.dart';

void main() => SlateServer.runApp(const MyApp());
```

`SlateServer.runApp` makes the binding, reads the launch values (through the plugin, since `Platform.environment` is empty on iOS and extras aren't environment on Android), puts them in place, starts the server as `SlateServer.start()` does, and runs the app. It has to be the first thing in `main` that makes the binding: an app that calls `WidgetsFlutterBinding.ensureInitialized()` before it can't take the look. Without Slate it runs the app as `runApp` does.

| Setting | What the app sees |
| --- | --- |
| `time` | `clock.now()` from [`package:clock`](https://pub.dev/packages/clock): the app runs inside a zone whose clock is fixed at `time`, as a local `DateTime`. Code that reads `DateTime.now()` gets the real time; switch it to `clock.now()`. Another isolate, such as one `compute` starts, has the real clock. |
| `zone` | The local zone of `DateTime`. On iOS slate launches the app with `TZ`. On Android `slate_flutter` sets the process's zone before the app's first frame where it can; where it can't, it doesn't take `zone`. |
| `appearance` | `MediaQuery.platformBrightnessOf(context)` and `PlatformDispatcher.platformBrightness`, so a `MaterialApp` with `themeMode: ThemeMode.system` (its default) and a `darkTheme` follows it. |
| `text_size` | `MediaQuery.textScalerOf(context)` and `PlatformDispatcher.textScaleFactor`, a linear scale by `text_size`. |
| `locale` | `PlatformDispatcher.locale` and `locales`, so `WidgetsApp` resolves the app's locale from it against `supportedLocales`, and `Localizations.localeOf(context)` is the result. |
| `accent` | Nothing, until the app uses it: Flutter has no system accent. The app reads `SlateServer.look.accent`, a `Color?`, and says it takes it with `SlateServer.runApp(app, accent: true)`. |

An app that takes the accent says so, and seeds its colours from it:

```dart
void main() => SlateServer.runApp(const MyApp(), accent: true);

ColorScheme.fromSeed(seedColor: SlateServer.look.accent ?? brand, brightness: brightness)
```

`slate_flutter` sets these on the platform dispatcher the app sees, the way `flutter_test`'s `TestPlatformDispatcher` does, so the app needs no widget of Slate's in its tree. `SlateServer.look` gives every setting this launch was given, each `null` when it wasn't. An app that starts with `SlateServer.start()` and its own `runApp` serves as before and takes none of them.

What the OS draws over the app (the status bar, the keyboard, a permission prompt) keeps the device's own settings. A shot from the app's server holds only what Flutter draws, so the status bar's clock is never in it.

## What the app reports

The app says what it took in a new `look` field of [`GET /info`](protocol.md#get-info), and in the same field of `shot.json` and the drive file, for a GPUI app that shoots or plays steps without a server:

```json
"look": {
  "takes": ["time", "zone", "appearance", "text_size", "locale"],
  "set": { "time": "2026-03-14T09:26:00", "appearance": "dark", "text_size": 1.5 }
}
```

| Field | What it is |
| --- | --- |
| `takes` | The settings this app can take: in a GPUI app `time` and `zone`, `appearance` when the app was started through `slate::application()` or `slate::hidden()`, and each one it registered a handler for before `attach`; in a Flutter app started with `SlateServer.runApp`, all but `accent`, `accent` when it said so, and `zone` only where the platform lets it set the zone. An app started with `SlateServer.start()` takes none. |
| `set` | Each setting the app applied, with the value it applied, in the form `slate.toml` takes. A value it was launched with but didn't apply isn't here. |

An app built before this field reports no `look`, which counts as taking nothing. Adding it leaves the protocol at version `1`, as [Versions](protocol.md#versions) allows.

## When the app can't take one

slate compares the settings the run sets with the app's `look` before the first test plays: after the server first answers, or, for an app without a server, when it reads `shot.json` or the drive file. Each setting the run sets has to be in `set` with the same value. When one isn't, the run stops before any test plays (exit 4), names each such setting and says why:

```text
slate: the app can't take accent: it registers no slate::look::on_accent handler
slate: the app can't take appearance: it builds its Application without slate::application() or slate::hidden()
slate: the app can't take zone: slate_flutter can't set the app's time zone on this Android device; leave zone out, and time still shows as set
slate: the app can't take time, appearance: its server reports no look (slate_flutter 0.1.0); start it with SlateServer.runApp from a slate_flutter that has it
slate: the app on "phone" runs with appearance light, and the run asks for dark: connect again with --appearance dark
```

- A setting the app can't take is never left out quietly: a shot taken without it would be a baseline that doesn't hold.
- A setting the run leaves alone isn't checked. The app's `set` still picks [the baselines](#baselines-for-each-look).
- Slate can't tell whether every part of the app reads through its clock and handlers. Only what the app reports is checked. [The clock](#the-clock) says how a missed read shows up.

## Baselines for each look

A run's [baselines](../README.md#screenshot-baselines) go in a folder for the look the app reports in `set`, so one suite keeps one set of baselines per look:

```text
baselines/flutter-ios/home.png                        no look set
baselines/flutter-ios/dark/home.png                   appearance dark
baselines/flutter-ios/dark+de-DE/home.png             appearance dark, locale de-DE
baselines/gpui-macos/light+text-1.5/home.png          appearance light, text_size 1.5
baselines/gpui-macos/accent-1e88e5/home.png           accent #1e88e5
```

- The folder's name joins, with `+`, each of these the app has set, in this order: the appearance, the locale, `text-` and the scale, `accent-` and the colour without its `#`.
- A run that sets nothing compares against the folder it always has, so baselines from before keep working.
- `time` and `zone` don't pick a folder: they hold a shot still, they don't change its look. Keep one time for a suite's baselines. A run with another time compares against the same ones and fails wherever the time shows.
- `appearance = "light"` set on purpose is its own folder, `light`, apart from the one with no look set, since a device's own appearance can be either.
- `report.json` gives the run's `look`, as the app reported it, and `report.html` shows it at the top.

Until slate picks the folder, a suite names a baseline for each look itself: [`looks.slate`](../crates/slate/examples/looks/looks.slate) compares `"${look}"`, with the look given as `--var look=…` beside the look's flags.

## What Slate never does

- It never changes a device's own settings: no `simctl ui`, no `adb shell settings`, no Mac system preferences. The look is the app's alone, for that launch, so other apps and later runs never see it.
- It never changes a look while the app runs. A run that needs another look launches the app again with it, or connects again.
- It never masks the clock for you: the fixed time is what makes a shot with the time in it match.
