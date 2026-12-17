# slate_flutter

A small server inside a Flutter app that lets `slate` read what's on screen and act on it: the app's semantics tree, presses, text, scrolls, waits and screenshots, over HTTP on the device's loopback only. It speaks the protocol in [docs/protocol.md](../../docs/protocol.md).

It reads the tree the way a screen reader does, from the semantics owner, so it needs no Flutter Driver and no change to the app's build. Android and iOS.

## Add it to an app

```yaml
dependencies:
  slate_flutter:
    git:
      url: https://github.com/mrgnhnt96/slate
      path: packages/slate_flutter
```

```dart
import 'package:slate_flutter/slate_flutter.dart';

void main() {
  SlateServer.start();
  runApp(const MyApp());
}
```

`SlateServer.start()` never throws, and the app runs the same whether or not it serves. It prints one line saying where it serves, or why it doesn't:

```text
slate: serving on 127.0.0.1:7528 with token 3f9c…
slate: not serving: ports 7528-7537 are in use
```

When it serves:

| Build | Launched with a token | Launched without one |
| --- | --- | --- |
| Debug | Serves; every request needs the token | Makes a token, prints it and serves; every request needs that token |
| Profile or release | Serves; every request needs the token | Opens no port and prints nothing |

So a build that reaches people's phones never listens unless the computer launched it with a token, and the app needs no build setting, flavor or entitlement for it. The token comes from the launch, which only the computer controls:

| Platform | Launch it with |
| --- | --- |
| Android | The launch intent's string extra: `adb shell am start -S -W -n <package>/<activity> --es SLATE_TOKEN "$TOKEN"`. The plugin reads it once, from the first activity, and takes it out of the intent. |
| iOS device | The launch environment: `xcrun devicectl device process launch --device <udid> --terminate-existing -e '{"SLATE_TOKEN":"…","SLATE_PORT":"7528"}' <bundle id>` |
| iOS simulator | `SIMCTL_CHILD_SLATE_TOKEN=$TOKEN SIMCTL_CHILD_SLATE_PORT=7528 xcrun simctl launch --terminate-running-process <device> <bundle id>` |

A token is 32 to 256 letters, digits, `-` or `_`; any other value serves nothing and says why. The server never prints a token it was launched with. On Android it also closes every connection that doesn't come from `adb` (uid shell or root) before reading a byte, since any app on the phone could launch this one with a token of its own.

| Platform | Where it listens | How the computer reaches it |
| --- | --- | --- |
| iOS simulator | `127.0.0.1`, on `SLATE_PORT` or the first free port from 7528 to 7537 | Directly: the simulator shares the Mac's loopback |
| iOS device | The same | `iproxy 7528:7528 -u <udid>`, over USB |
| Android | The abstract Unix socket `@slate_<package>` | `adb forward tcp:0 localabstract:slate_<package>` |

```sh
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:7528/tree
curl -H "Authorization: Bearer $TOKEN" -d '{"press": "add"}' http://127.0.0.1:7528/act
```

## Give widgets ids

A node's `id` is its `Semantics` identifier:

```dart
Semantics(
  identifier: 'add',
  child: ElevatedButton(onPressed: add, child: const Text('Add')),
)
```

A `Semantics` that only adds an id makes a node with nothing else in it, and the button's own node sits under it. The id goes down to the first node under it that says something (a role, text, state or action), as long as nothing on the way branches, so `{"press": "add"}` presses the button. A `Semantics` around several nodes keeps its id.

Other things the tree does that are worth knowing:

- A node that merges its children, such as a `ListTile`, has one label made of theirs and no children of its own.
- A node with no label takes its tooltip as its label.
- An obscured text field has no `value`.
- A list builds the rows just past its edge and marks them hidden. An id, role or label skips hidden nodes, as `slate`'s selectors do, and the `404 no_node` answer names them; their `ref` reaches them.

## What it does

`GET /info`, `GET /tree`, `POST /act`, `POST /wait`, `GET /idle`, `GET /shot`, and `GET` and `POST /overlay`, with the checks the protocol asks for: a loopback `Host`, no `Origin`, the token, and a body of 1 MiB at most. Requests are answered one at a time.

`POST /act` does `press`, `long_press`, `focus`, `set_text`, `scroll` with a node, `show`, `increase`, `decrease`, `type` (which adds to the focused text field's text), and `set_value` and `clear`, a steps file's `set` and `clear` on a text field, which focus it first. A `long_press` from a steps file comes with its `duration`, which this server takes but can't hold for: a semantics long press has no hold time. Pointer steps (`click`, `move`, `drag`, `scroll` at a point), `key`, `menu`, `menus` and `resize` answer `501 unsupported`. `GET /info` lists what this server does.

After an act the server draws a frame and waits until the app is idle, for at most a second, before it answers.

`GET /shot` is a PNG of the root layer in device pixels, with the pixels per point in its `Slate-Scale` header.

`/overlay` is how `slate pick --to` and `slate record --to` work on the app: the server puts an overlay over the app's widgets, in the `Overlay` its `MaterialApp`, `CupertinoApp` or `WidgetsApp` has, and hands `slate` each touch with the tree under it and each change to the focused field's text. `slate` says what the overlay shows: an outline on a node, and a card with its selector and a hint, with Done and Use app (pick) or Check (record). The overlay turns itself off when `slate` hasn't read it for 10 s. See [`docs/protocol.md`](../../docs/protocol.md#get-overlay-and-post-overlay) and [Point at a control](../../README.md#pick-on-a-phone) in the main README.

## Fix the time and look for a test

Start the app with `SlateServer.runApp` in place of `runApp`, and it takes the time, time zone, appearance, text size and locale a run sets in `slate.toml`, a `.slate` file's `app` block or flags, as [docs/time-and-look.md](../../docs/time-and-look.md) describes. It also turns the server on, as `SlateServer.start()` does.

```dart
void main() => SlateServer.runApp(const MyApp());
```

It has to make the binding itself, so call it before anything else in `main` does: an app that calls `WidgetsFlutterBinding.ensureInitialized()` first runs as before and takes no look. It takes the look only when the server turns on, so a release build launched without a token runs as `runApp` would.

| Setting | What the app sees |
| --- | --- |
| `time` | `clock.now()` from [`package:clock`](https://pub.dev/packages/clock) stays on it for the whole launch. `DateTime.now()` still gives the real time, so read the time the app shows through `clock`. |
| `zone` | `DateTime`'s local zone. iOS gets `TZ` from the launch, and Android's plugin sets it before the app runs. |
| `appearance` | `MediaQuery.platformBrightnessOf(context)`, so `MaterialApp`'s `ThemeMode.system` picks `darkTheme`. |
| `text_size` | `MediaQuery.textScalerOf(context)`, a linear scale. |
| `locale` | `PlatformDispatcher.locales`, resolved against the app's `supportedLocales`. |
| `accent` | `SlateServer.look.accent`, for an app that says it takes it with `SlateServer.runApp(app, accent: true)`. |

```dart
void main() => SlateServer.runApp(const MyApp(), accent: true);

ColorScheme.fromSeed(seedColor: SlateServer.look.accent ?? brand, brightness: brightness)
```

`SlateServer.look` gives every setting the launch was given, each null when it wasn't. `GET /info` says which settings the app takes and which it set, and `slate` stops a run whose app can't take one it asks for. The example app takes them all, shows the date and time from `clock`, and speaks English or German.

## Let tests wait for loads

`GET /idle`, and `wait for idle` in a test, say the app is idle when no frame is waiting to be drawn, no animation is running and nothing the app marked is loading. The app can be still, with nothing to draw, while a fetch is on its way; only the app knows that, so mark each load a test should wait for:

```dart
final messages = await SlateLoading.during('the inbox', fetchInbox());
```

For work that ends somewhere else, hold the mark and end it:

```dart
final loading = SlateLoading('the inbox');
// ...
loading.done();
```

While the server serves, text cursors don't blink (`EditableText.debugDeterministicCursor`): on iOS a blinking cursor is an animation that never ends, and a steady one makes shots the same each time.

A wait that runs out names it: `still busy after 5000 ms: the app is loading the inbox`. A mark is a list entry, so it's fine in builds that don't serve.

## Develop

```sh
flutter test                   # the package's tests
cd example && flutter run      # the example app, with ids on every widget
dart run pigeon --input pigeon/messages.dart   # after changing pigeon/messages.dart
```

The native side only reads the app's id, name, version and build for `GET /info`, the launch token and port, and the launch's look, and sets the process's time zone to the launch's `SLATE_ZONE`.
