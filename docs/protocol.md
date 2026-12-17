# In-app server protocol

The rules an app's built-in Slate server follows, so that `slate` can read and drive a Flutter app on a phone and a GPUI app on a Mac the same way: what each endpoint takes and returns, when the server may open a port, and how the computer launches an app with a token and reaches it.

This page is the spec that the Flutter package, the GPUI server and the `slate` client are built to. A GPUI app serves it from `slate::attach` (`crates/slate/src/server.rs`) and a Flutter app from `SlateServer.start()` (`packages/slate_flutter`), each by the rules in [When the server turns on](#when-the-server-turns-on). Where this page and the code disagree, one of them is a bug.

**Contents:** [Where the server listens](#where-the-server-listens) · [When the server turns on](#when-the-server-turns-on) · [Launch an app with a token](#launch-an-app-with-a-token) · [Requests](#requests) · [Nodes](#nodes) · [Targets](#targets) · [`GET /info`](#get-info) · [`GET /tree`](#get-tree) · [`POST /act`](#post-act) · [`POST /wait`](#post-wait) · [`GET /idle`](#get-idle) · [`GET /shot`](#get-shot) · [`GET /permissions`](#get-permissions) · [`POST /permissions`](#post-permissions) · [Errors](#errors) · [How `slate drive` uses it](#how-slate-drive-uses-it) · [Versions](#versions) · [Launching store builds](#launching-store-builds-with-a-token) · [Limits](#limits)

## Where the server listens

The server speaks HTTP/1.1 with JSON bodies, on the device's own loopback and nowhere else. It never binds `0.0.0.0`, a Wi-Fi address or `::`, so nothing on the network can reach it. The computer reaches it through the cable's tunnel.

| Platform | Listens on | The computer reaches it with |
| --- | --- | --- |
| Android | The abstract Unix socket `slate_<package>`, such as `@slate_com.example.app` | `adb forward tcp:0 localabstract:slate_<package>`, which prints the computer's port |
| iOS device | TCP `127.0.0.1:<port>` | `iproxy <computer port>:<port> -u <udid>`, over USB |
| iOS simulator | TCP `127.0.0.1:<port>`, which is the Mac's own loopback | Nothing: connect to `127.0.0.1:<port>` |
| macOS (GPUI) | TCP `127.0.0.1:<port>` | Nothing: connect to `127.0.0.1:<port>` |

On Android the server accepts a connection only when the peer's uid, read with `SO_PEERCRED` (the Flutter package asks for it with Dart's `Socket.getRawOption`), is `2000` (shell, which `adbd` runs as) or `0` (root, under `adb root`). It closes every other connection before reading a byte. This is the guard that stops another app on the phone from talking to the server: any app can start the launcher activity with an intent extra of its own choosing, and any app can connect to a loopback TCP port, but only `adb` connects as shell. Chrome's DevTools socket on Android uses the same check. A Unix socket also needs no `INTERNET` permission, which Flutter adds to release builds only when the app asks for it.

### Ports

On iOS and macOS the port is `SLATE_PORT` when the app was launched with one, and the server binds that port or nothing. Without it the server tries `7528`, then each port up to `7537`, and binds the first that's free, so several debug apps on one Mac each get one. `slate` tells them apart with [`GET /info`](#get-info): attaching to a simulator app without `--port`, it asks each port in turn and keeps the one whose server takes its token. `slate` passes `SLATE_PORT` whenever it launches an app itself, picking a free port on the Mac for a simulator or Mac app.

### What the server prints

The server prints one line when it starts, so a person running the app, or `slate` reading the app's output, sees where it is:

```text
slate: serving on 127.0.0.1:7528
slate: serving on @slate_com.example.app
```

A debug build launched without a token adds the one it made:

```text
slate: serving on 127.0.0.1:7528 with token 9f2c4e0b7a1d4f3e8b6a5c2d1e0f9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d3e2f
```

When it can't start, it prints why and serves nothing; the app itself carries on:

```text
slate: not serving: SLATE_TOKEN must be 32 to 256 letters, digits, - or _
slate: not serving: port 7528 is in use
slate: not serving: ports 7528-7537 are in use
```

A release build launched without a token prints nothing and opens nothing.

## When the server turns on

The app turns the server on with one call: `SlateServer.start()` in Flutter's `main`, and `slate::attach`, which a GPUI app already calls for its main window. The call reads the build mode and the launch token, and opens a socket only when this table says to.

| Build | Launched with a token | Launched without one |
| --- | --- | --- |
| Debug (`kDebugMode`, `cfg!(debug_assertions)`) | Serves, and every request must carry the token | Makes its own token, prints it, and serves; every request must carry that token |
| Profile or release | Serves, and every request must carry the token | Opens no port and starts no server |

A debug build launched without a token still serves, so an app started by `flutter run` or `cargo run` can be driven: its serving line carries the token it made, for the person running it to pass to `slate`. Every request carries a token in every build. Anything that may reach a phone in someone's hand, which includes every TestFlight, App Store, Play and profile build, never listens unless the computer launched it with a token.

### The token

`slate` makes a new token for each launch: 32 bytes from the operating system's secure random source, written as 64 lowercase hex characters. The app reads it at launch and keeps it in memory.

- The server accepts a token of 32 to 256 characters, each a letter, a digit, `-` or `_`. Any other value is a mistake on the computer's side, so the server prints why and serves nothing, in every build mode.
- The server compares tokens in constant time.
- The server never prints a token it was launched with, never returns a token and never writes one to a file. The one it prints is a token a debug build made for itself, in its own output, which only the person or tool running the app sees: Android lets an app read only its own log lines, and iOS doesn't let apps read each other's output.

### Where the app reads the token and port

Each platform has one launch channel that only the computer controls. The names are the same everywhere.

| Platform | Token | Port |
| --- | --- | --- |
| Android | Launch intent string extra `SLATE_TOKEN` | Not used: the socket is named after the package |
| iOS | Launch environment `SLATE_TOKEN` | Launch environment `SLATE_PORT` |
| macOS | Environment `SLATE_TOKEN` | Environment `SLATE_PORT` |

On Android the package reads the extra from the activity's launch intent once, when it attaches to the activity. An intent that arrives later, through `onNewIntent`, never turns the server on or changes its token. `slate` launches with `am start -S` so the app is stopped first and the extra comes on a fresh launch.

These variables are separate from the hidden-window ones in the [README](../README.md#what-the-command-and-the-app-say-to-each-other). `SLATE=1` still hides a GPUI app's window, with or without a server.

## Launch an app with a token

Each block launches a release build with a token and makes one request to check that it answers. The server starts while the app does, so a request sent straight after launch may find nothing listening yet; `slate` retries `GET /info` until it answers or its `--timeout` runs out. Put the app's package or bundle id where it says `com.example.app`.

### Android

The launcher activity is always exported, so `am start` can name it. Find it, launch the app with the token, then forward a computer port to the socket:

```sh
TOKEN=$(openssl rand -hex 32)
ACTIVITY=$(adb shell cmd package resolve-activity --brief -c android.intent.category.LAUNCHER com.example.app | tail -n 1)
adb shell am start -S -W -n "$ACTIVITY" --es SLATE_TOKEN "$TOKEN"
PORT=$(adb forward tcp:0 localabstract:slate_com.example.app)
curl -H "Authorization: Bearer $TOKEN" "http://127.0.0.1:$PORT/info"
```

`-S` stops the app first, `-W` waits until it has launched, and `adb forward tcp:0` prints the computer port it picked. Remove the forward afterwards with `adb forward --remove tcp:$PORT`.

### iOS device

`devicectl` passes the environment as a JSON object whose keys and values are all strings. `--terminate-existing` stops a running copy first, so the app starts with this environment. `iproxy` then carries a Mac port to the phone's loopback over USB:

```sh
TOKEN=$(openssl rand -hex 32)
xcrun devicectl device process launch --device <udid> --terminate-existing \
  -e "{\"SLATE_TOKEN\":\"$TOKEN\",\"SLATE_PORT\":\"7528\"}" com.example.app
iproxy 7528:7528 -u <udid> &
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:7528/info
```

Without `-e`, `devicectl` passes each variable from its own environment that starts with `DEVICECTL_CHILD_`, with the prefix removed. With `-e`, its help says the object overrides them.

### iOS simulator

`simctl` passes each variable from its own environment that starts with `SIMCTL_CHILD_`, with the prefix removed. The simulator shares the Mac's loopback, so no forward is needed:

```sh
TOKEN=$(openssl rand -hex 32)
SIMCTL_CHILD_SLATE_TOKEN=$TOKEN SIMCTL_CHILD_SLATE_PORT=7528 \
  xcrun simctl launch --terminate-running-process <device> com.example.app
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:7528/info
```

Flutter builds only debug apps for the simulator. To test the release rules on one, [`scripts/ios-sim-release.sh`](../scripts/ios-sim-release.sh) builds the `slate_flutter` example in release for iPhone and converts it into an app an arm64 simulator runs, then installs it:

```sh
scripts/ios-sim-release.sh --simulator <device>     # from the repo root
slate connect --simulator dev.slate.slateFlutterExample --device <device>
```

For another app, `--project <dir>` builds that Flutter project instead, with its own build flags after `--` (`-- --flavor dev --dart-define=...`), and `--app <Runner.app or .ipa>` converts a release build for iPhone the app already has.

The converted app is launched like any other: `slate connect` passes the token and port the same way, and `GET /info` answers `"mode": "release"`. A Flutter release build on iOS logs `print` only to the unified log, not to stdout, so its `slate:` line shows in `xcrun simctl spawn <device> log show --predicate 'eventMessage CONTAINS "slate: "'`. See [Limits](#limits) for what the conversion needs.

### macOS

Run the app's binary with the variables set, or pass them through `open`:

```sh
TOKEN=$(openssl rand -hex 32)
SLATE_TOKEN=$TOKEN SLATE_PORT=7528 path/to/App.app/Contents/MacOS/App &
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:7528/info
```

Through `open`, `-n` starts a new copy even when one is running:

```sh
open -n --env SLATE_TOKEN="$TOKEN" --env SLATE_PORT=7528 path/to/App.app
```

## Requests

Every request goes through these checks, in this order, before the server reads its body:

1. **Host.** The `Host` header's host part is `127.0.0.1`, `localhost` or `[::1]`, with any port. A port forward changes the port, so the server doesn't check it. Anything else gets `403 forbidden`, which stops a web page from reaching the server through a DNS name that points at `127.0.0.1`.
2. **Origin.** A request with an `Origin` header gets `403 forbidden`. Browsers send it on the requests a web page makes, and `slate` never does. The server never sends CORS headers.
3. **Token.** The request carries `Authorization: Bearer <token>`. A missing or wrong token gets `401 unauthorized`, the same answer for both.

After those:

- A request body is JSON, `Content-Type: application/json`, at most 1 MiB. A larger one gets `413 too_large`.
- The server handles one request at a time, in the order they arrive. A second request waits for the first to finish.
- `GET` requests change nothing in the app.
- An unknown field in a request body gets `400 bad_request` naming the field, so a client newer than the server learns that the server can't do what it asked rather than having part of it ignored.
- A client ignores fields in a response that it doesn't know.

### Windows

Every endpoint takes the window it's about as `?window=<title or id>`, percent-encoded: `GET /tree?window=Accounts`, `POST /act?window=My%20Accounts`. Without it a request is about the app's main window, the one it attached to. The name is a window's id from the [tree's `windows`](#get-tree) or its exact title, the id tried first. A name no open window has gets `404 no_window`, and a title two windows share gets `409 ambiguous`; both messages list the open windows with their ids. The tree, shot, acts and waits of a request are all of the window it names, and a GPUI app makes that window the key window while it's hidden, so keys and focus go to it.

Only a server whose [`GET /info`](#get-info) says `"windows": true` names windows: a GPUI app built with this `slate`. `slate_flutter` drives the one view it's in.

`rev` counts across windows, so a `ref` read in one window is stale in another: read the tree of the window you act in.

The protocol has no TLS. The bytes stay on the device's loopback, the Mac's loopback, or inside `adb`'s and usbmux's own connections over the cable.

## Nodes

A node is one element of the app's accessibility tree, in the shape `crates/slate/src/tree.rs` already writes for a `tree` step, so a test reads a Flutter tree and a GPUI tree the same way. Fields that are absent mean "no" or "none", except a state: a node with no `selected` is something the app gave no selected state, so neither `is selected` nor `is not selected` holds for it.

```json
{
  "ref": 41,
  "role": "Button",
  "mac_role": "Button",
  "id": "send",
  "label": "Send",
  "frame": { "x": 10.0, "y": 20.0, "width": 100.0, "height": 40.0 },
  "enabled": true,
  "focused": false,
  "actions": ["press", "focus"]
}
```

| Field | Type | What it is | GPUI | Flutter |
| --- | --- | --- | --- | --- |
| `ref` | integer | The server's handle for the node, for [targets](#targets). Valid for the tree it came from. | AccessKit `NodeId`; a node GPUI's record doesn't pair gets one from the order it was read in | `SemanticsNode.id` |
| `role` | string | What the node is, as an AccessKit role name: `Button`, `Label`, `TextInput`. | The GPUI `Role` | Mapped, in [Flutter roles](#flutter-roles) |
| `mac_role` | string, optional | macOS's accessibility role without `AX`: `StaticText`. | Always | Never |
| `id` | string, optional | The app's own id for it. | `.accessibility_id(...)` | `Semantics(identifier: ...)` |
| `label` | string, optional | Its text. | `.aria_label(...)` | `label` |
| `value` | string, optional | What it holds: a text field's text, a slider's value. | AX value | `value`; absent for an obscured text field |
| `hint` | string, optional | What happens when it's used. | Never | `hint` |
| `selected` | boolean, optional | Whether it's the selected item in a list, tab bar or table. | `.aria_selected(...)`, from GPUI's record; AX selected for a row or tab it doesn't pair | `isSelected` |
| `checked` | boolean, optional | Whether a checkbox, switch or radio button is on. Absent for a mixed one. | `.aria_toggled(...)`, from GPUI's record; AX value where it doesn't pair | `isChecked`, or `isToggled` for a switch |
| `expanded` | boolean, optional | Whether a disclosure, menu or tree row is open. | `.aria_expanded(...)`, from GPUI's record | `isExpanded` |
| `busy` | boolean, optional | Whether it's loading or working. | Never: GPUI has no way to set it | Never: Flutter has no busy flag |
| `invalid` | boolean, optional | Whether a field's value fails its validation. | Never: GPUI has no way to set it | `validationResult` |
| `current` | boolean, optional | Whether it's the one you're on: the page, step or place in a set. | Never: GPUI has no way to set it | Never: Flutter has no current flag |
| `hidden` | boolean, optional | In the tree but not drawn: offstage, or left out of what a screen reader reads. Written only when true. | Not read yet | `isHidden` |
| `clipped` | boolean, optional | Its middle is out of view: outside the window, or scrolled out of a scroll area, or a list, table, grid or tree, it's in. Written only when true. | Computed | Computed, the same way |
| `covered` | boolean, optional | Something drawn over it takes its middle: a tap there would land on another node, not on it or one inside it. A plain container (a `GenericContainer` with no text or action) covers nothing itself, only what's in it does. Written only when true. | Computed from the tree, which is in drawing order | Computed from the semantics children's hit-test order, which is their painting order |
| `frame` | object | Where it is: `x`, `y`, `width`, `height` in points from the window's top left. | Window points | Logical pixels in the `FlutterView` |
| `enabled` | boolean | Whether it takes input. | AX enabled | `isEnabled`, or `true` when it has no enabled state |
| `focused` | boolean | Whether it has the keyboard focus. | AX focused | `isFocused` |
| `actions` | array of strings, optional | What [`POST /act`](#post-act) can do to it, from the list after this table. | `press`, `focus` | From `SemanticsAction`s |
| `view`, `source` | string, optional | The GPUI view that drew it and where it was built (`src/inbox.rs:42:9`, debug only). | Yes | Never |
| `children` | array of nodes, optional | The nodes inside it. | Yes | Yes |

A Flutter frame is in logical pixels, which are points on iOS and density-independent pixels on Android, measured from the top left of the app's view. On a phone that view fills the screen, status bar included.

The node actions, and the Flutter `SemanticsAction` each comes from:

| Action | Flutter | What it does |
| --- | --- | --- |
| `press` | `tap` | What a tap or VoiceOver's double tap does. |
| `long_press` | `longPress` | What a long press does. |
| `focus` | `focus` | Moves the keyboard focus to it. |
| `set_text` | `setText` | Replaces a text field's text. |
| `scroll_up`, `scroll_down`, `scroll_left`, `scroll_right` | `scrollDown`, `scrollUp`, `scrollRight`, `scrollLeft` | Scrolls a page so content further in that direction comes into view. Flutter names the way the finger moves, so `scroll_down` is Flutter's `scrollUp`. |
| `show` | `showOnScreen` | Scrolls its ancestors until it's in view. |
| `increase`, `decrease` | `increase`, `decrease` | Moves a slider or stepper one step. |

`tree.rs` has every field here except `hint`, and the actions other than `press` and `focus`; those, and `mac_role` becoming optional, come with the servers. The Mac reader doesn't fill `hidden` yet.

The states are `selected`, `checked`, `expanded`, `disabled` (the opposite of `enabled`), `focused`, `busy`, `invalid` and `current`. `is <state>`, selectors such as `row[selected]` and a node value's `.selected` take each of them. `enabled`, `disabled` and `focused` hold for every node. The others are written only for a node the app gave that state, true or false; `is <state>` and `is not <state>` both fail on a node without it, saying it isn't something that has it, and a selector's `[!busy]` matches it. A web view's nodes take `busy`, `invalid` and `current` from `aria-busy`, `aria-invalid` and `aria-current`; any value but `false` is on.

On the Mac, GPUI's record (`Window::debug_a11y_tree_json`) says what the app set, so where a node pairs with it, `selected`, `checked` and `expanded` come from there and nothing else: macOS's accessibility API gives `selected` only for a row or tab and never `expanded`, and gives a tab's selected state as its value. A mixed toggle leaves `checked` out on both kinds of app. The `rev` and `window` of a tree response wrap the existing `nodes`.

### Flutter roles

The Flutter package names a node's role from the first row that fits, so selectors like `button "Send"` match on both kinds of app:

| Flutter semantics | `role` |
| --- | --- |
| A `SemanticsRole` other than `none` | Its AccessKit name: `tab` is `Tab`, `tabBar` is `TabList`, `dialog` is `Dialog`, `alertDialog` is `AlertDialog`, `list` is `List`, `listItem` is `ListItem`, `menu` is `Menu`, `menuItem` is `MenuItem`, `table` is `Table`, `row` is `Row`, `cell` is `Cell`, `radioGroup` is `RadioGroup`, `progressBar` is `ProgressIndicator` |
| `isTextField` and `isMultiline` | `MultilineTextInput` |
| `isTextField` | `TextInput` |
| `isButton` | `Button` |
| `isLink` | `Link` |
| `hasToggledState` | `Switch` |
| `hasCheckedState` and `isInMutuallyExclusiveGroup` | `RadioButton` |
| `hasCheckedState` | `CheckBox` |
| `isSlider` | `Slider` |
| `isHeader` | `Heading` |
| `isImage` | `Image` |
| `hasImplicitScrolling` | `ScrollView` |
| A label and no children | `Label` |
| Anything else | `GenericContainer` |

## Targets

A target picks the node an action or a wait is about. On the wire it takes two of the forms a steps file uses, plus a `ref`:

| Form | Picks |
| --- | --- |
| `"send"` | The node whose `id` is `send`. |
| `{"role": "button", "label": "Send"}` | The node matching every field given, out of `id`, `role` and `label`. A role matches the app's name or `mac_role`, ignoring case, spaces, dashes and an `AX` prefix; `id` and `label` match exactly. |
| `{"ref": 41}` | The node with that `ref` in the tree it came from. |

A target that matches no node gets `404 no_node`, and one that matches several gets `409 ambiguous`, listing them, so the server never acts on one by chance. The messages follow the ones `tree.rs` writes, with advice that fits a wire target, which can't carry selector words like `first`:

```text
no node is "archive"
2 nodes are "Send": Button "Send" (id "send") at 10,20, Row "Send" at 10,80; add a role, label or id, or send a ref
```

A steps file's third form, a selector (`{"select": "row in #inbox first"}`, in the [README's selector table](../README.md#selectors)), never goes to the server, which answers it with `400 bad_request`. `slate` reads [`GET /tree`](#get-tree), picks the node with the selector on the computer, and sends its `ref`. The language then lives in one place, the `slate` crate, and the Flutter package doesn't need its own copy.

A `ref` names a node in the tree with the `rev` it came from. A server that can tell the node is still the same one accepts the `ref` in a later tree too. One that can't, or whose node has gone, answers `409 stale`, and `slate` reads the tree again and picks again, once. A GPUI server keeps an AccessKit id good for as long as the node lives; a ref it gave from read order (2^52 and up) is good only while `rev` stays the same.

## `GET /info`

Says which app answered and what its server can do. `slate` calls it first, to check it reached the app it launched and that it speaks a protocol version `slate` knows.

```sh
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:7528/info
```

A Flutter app's release build on an iPhone answers:

```json
{
  "protocol": 1,
  "server": "slate_flutter 0.1.0",
  "kit": "flutter",
  "platform": "ios",
  "app": { "id": "com.example.app", "name": "Example", "version": "1.2.0", "build": "15" },
  "pid": 4182,
  "mode": "release",
  "window": { "x": 0.0, "y": 0.0, "width": 393.0, "height": 852.0, "scale": 3.0 },
  "act": ["press", "long_press", "focus", "set_text", "scroll_node", "show", "increase", "decrease", "type", "click", "move", "scroll", "drag"]
}
```

| Field | What it is |
| --- | --- |
| `protocol` | The protocol version, `1`. See [Versions](#versions). |
| `server` | The package or crate and its version. |
| `kit` | `flutter` or `gpui`. |
| `platform` | `android`, `ios` or `macos`. |
| `app` | The bundle id or package name, the display name, the version and the build number. |
| `pid` | The app's process id. |
| `mode` | `debug`, `profile` or `release`. |
| `window` | Where the app's view starts on the screen (`x`, `y`) and its size (`width`, `height`), in points, and its pixels per point (`scale`). A point in the view is device pixel `(x + px) * scale` across and `(y + py) * scale` down, which is how `slate` [touches it through the OS](#touches-the-os-sends). A Flutter app asks its platform for its `FlutterView`'s place on the screen, and says `0, 0` when it can't; a GPUI app always says `0, 0`. A server that leaves out `x` and `y` means `0`. |
| `act` | The [`POST /act`](#post-act) forms this server does, by their key. `scroll` is the wheel turn at a point and `scroll_node` the node form. A form not listed gets `501 unsupported`. |
| `idle` | `true` when the server says when the app is idle: it answers [`GET /idle`](#get-idle) and `POST /wait` with `idle`. A server that leaves it out doesn't, and answers those with `404 no_endpoint` and `400 bad_request`. A GPUI app built with this `slate` and a Flutter app with this `slate_flutter` say `true`. |
| `windows` | `true` when the server takes [`?window=`](#windows) on every endpoint, lists `windows` in `GET /tree`, does `close_window` and waits for a window with `POST /wait`. A server that leaves it out drives one window. |
| `overlay` | `true` when the server draws the overlay [`slate pick --to` and `slate record --to`](#get-overlay-and-post-overlay) use. A Flutter app with this `slate_flutter` says `true`. |
| `look` | The [time and look](time-and-look.md) the app takes and what it applied: `takes`, the settings it can take, and `set`, each one this launch gave it and it applied, by key, with `text_size` a number and the rest strings. `{"takes": ["time", "zone", "appearance", "accent"], "set": {"time": "2026-03-14T09:26:00", "appearance": "dark"}}`. Left out by a server that doesn't take them, or before the app's window is attached. `shot.json` and the drive file of an app without a server carry the same `look`. |

## `GET /tree`

Returns the window's accessibility tree, hidden and clipped nodes included, so a selector can ask for them.

```sh
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:7528/tree
```

A window with one button answers:

```json
{
  "rev": 12,
  "window": { "x": 0.0, "y": 0.0, "width": 393.0, "height": 852.0, "scale": 3.0 },
  "nodes": [
    {
      "ref": 1,
      "role": "GenericContainer",
      "frame": { "x": 0.0, "y": 0.0, "width": 393.0, "height": 852.0 },
      "enabled": true,
      "focused": false,
      "children": [
        {
          "ref": 41,
          "role": "Button",
          "id": "send",
          "label": "Send",
          "frame": { "x": 10.0, "y": 20.0, "width": 100.0, "height": 40.0 },
          "enabled": true,
          "focused": false,
          "actions": ["press", "focus"]
        }
      ]
    }
  ],
  "windows": [
    { "id": 1, "title": "Inbox", "main": true, "width": 393.0, "height": 852.0 },
    { "id": 3, "title": "Accounts", "width": 480.0, "height": 360.0 }
  ]
}
```

`windows` lists the app's open windows by id, with their title and size in points; `main` marks the main window. It's there on a server whose [`GET /info`](#get-info) says `"windows": true`, and `window` and `nodes` are those of the window the request [names](#windows).

`rev` goes up by at least one whenever the tree changes, and a [`POST /wait`](#post-wait) can wait for it to change. Each [node](#nodes) is as described there. The server reads the tree as it is when the request arrives and doesn't wait for anything to load.

## `POST /act`

Does one thing to the app, then waits for the app before it answers, so the next request sees the result: a GPUI app 50 ms and for a frame to draw, a Flutter app for a frame to draw and then until it's [idle](#get-idle), for at most 1 s. A Flutter app that isn't idle by then still answers: the action happened, and a wait for idle is what says what's still busy. The body is one step in the form a steps file uses, or one of the forms new here.

```sh
curl -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"press": "send"}' http://127.0.0.1:7528/act
```

The answer to a node action carries the node it acted on, without its children:

```json
{ "node": { "ref": 41, "role": "Button", "id": "send", "label": "Send", "frame": { "x": 10.0, "y": 20.0, "width": 100.0, "height": 40.0 }, "enabled": true, "focused": false, "actions": ["press", "focus"] } }
```

An action with no node answers `{}`. A `menus` step answers with the menu bar, in [`menus`](#menus).

### Node actions

Each one needs its action in the node's `actions`, or it gets `422 no_action`. A disabled node gets `422 disabled`. The forms that act like a finger, `press` and `long_press`, also need the node in view, or they get `422 out_of_view` with the message `tree.rs` writes: `Button "Send" (id "send") at 10,20 is out of the window's view; scroll to it first`.

| Body | What it does | GPUI | Flutter |
| --- | --- | --- | --- |
| `{"press": <target>}` | Presses it, so its tap or click handler runs. | Yes | Yes |
| `{"long_press": <target>}`, `{"long_press": {"node": <target>, "duration": 800}}` | Long-presses it. The second form is a steps file's `long_press`, which `slate drive` sends with its hold time in milliseconds; Flutter's semantics long press has no hold, so it checks `duration` and leaves it unused. | No | Yes |
| `{"focus": <target>}` | Moves the keyboard focus to it. | Yes | Yes |
| `{"set_text": {"node": <target>, "text": "Hello"}}` | Replaces a text field's text. | No | Yes |
| `{"set_value": {"node": <target>, "value": "Hello"}}`, `{"clear": <target>}` | A steps file's `set` and `clear`: sets a field's text or a slider's value, or empties a field. Flutter sets only a text field's text, focusing it first, since its fields take text only with the focus; a `value` that isn't text gets `501 unsupported` there. | Yes | Yes |
| `{"scroll": {"node": <target>, "direction": "down"}}` | Scrolls it one page: `up`, `down`, `left` or `right`, the content that comes into view. | No | Yes |
| `{"show": <target>}` | Scrolls its ancestors until it's in view. | No | Yes |
| `{"increase": <target>}`, `{"decrease": <target>}` | Moves a slider or stepper one step. | No | Yes |

`scroll` with `node` is the node form, which [`GET /info`](#get-info) lists as `scroll_node`. `scroll` with `x` and `y`, from a steps file, is a wheel turn at a point, in [Window actions](#window-actions), listed as `scroll`.

### Window actions

These are the steps a steps file has today, with the same JSON and meaning as in the [README's steps table](../README.md#drive-it-with-keys-and-clicks). Points are in window points from the top left, or a `node`, whose middle is used.

| Body | GPUI | Flutter |
| --- | --- | --- |
| `{"key": "cmd-k"}` | Yes | No |
| `{"type": "Hello"}` | Yes | Yes: adds the text to the end of the focused text field's text through `setText`, with no key events |
| `{"click": {"x": 10, "y": 20}}` | Yes | Yes, as pointer events through the gesture binding. The left button only |
| `{"move": {"x": 10, "y": 20}}` | Yes | Yes, as a mouse pointer hovering |
| `{"scroll": {"x": 10, "y": 20, "dy": 200}}` | Yes | Yes, as a pointer scroll event |
| `{"drag": {"from": {"x": 10, "y": 20}, "to": {"x": 200, "y": 20}}}` | Yes | Yes, as a touch pointer moving |
| `{"press_at": {"node": "card"}}`, `{"move_to": {"node": "bin", "moves": 10}}`, `{"release": {}}` | Yes | Yes, as a touch pointer held down between acts. No `modifiers`, and a `move_to` only with a press held |
| `{"menu": "View > Hide Sidebar"}` | Yes | No |
| `{"menus": "name"}` | Yes | No |
| `{"resize": "1024x700"}` | Yes | No |
| `{"close_window": {}}`, `{"close_window": {"window": "Accounts"}}` | Yes: closes the window the request [names](#windows), or the one the body names by its title or id. Answers `{}` | No |

A form the server doesn't do gets `501 unsupported`, and [`GET /info`](#get-info) lists the ones it does. The steps `wait`, `until`, `expect`, `shot`, `tree` and `accessibility` aren't act forms; [How `slate drive` uses it](#how-slate-drive-uses-it) says what takes their place. Sending one gets `400 bad_request`, naming the endpoint to use.

### Menus

A `menus` act answers with the menu bar as it would show now, the same record a `menus` step saves today, under `menus`:

```json
{ "menus": [ { "title": "View", "enabled": true, "items": [ { "title": "Hide Sidebar", "shortcut": "⌃⌘S", "enabled": true } ] } ] }
```

The record's fields are the ones `crates/slate/src/menus.rs` writes. The name in the request is for `slate`, which saves the record as `<name>.json`.

## `POST /wait`

Waits on the server until a node shows up, goes away, the tree changes or the app is idle, so a test doesn't sleep for a guessed time.

| Body | Answers when |
| --- | --- |
| `{"node": <target>}` | A node matches the target. Answers `{"node": <node>}`. |
| `{"node": <target>, "gone": true}` | No node matches the target. Answers `{}`. |
| `{"changed": 12}` | The tree's `rev` is no longer `12`. Answers `{"rev": 13}`. |
| `{"idle": true}` | [`GET /idle`](#get-idle) would say `"idle": true`. Answers `{}`. Only on a server whose `GET /info` says `"idle": true`. |
| `{"window": "Accounts"}` | A window with that title or id is open. Answers `{}`. Only on a server whose `GET /info` says `"windows": true`. |
| `{"window": "Accounts", "gone": true}` | No window has that title or id. Answers `{}`. |

The node and tree forms draw a frame before each look. Each form takes an optional `"timeout"` in milliseconds, `5000` when it's left out and at most `120000`. When it runs out the answer is `408 timeout`, with the message `no node is "results" after 5000 ms` for a node, `window "Accounts" is not open after 5000 ms: the open windows are "Inbox" (1, main)` for a window, and for `idle` what was still busy at the last look: `still busy after 5000 ms: an animation is running; the app is loading the inbox`. A GPUI app looks again every 50 ms; each look takes about 40 ms more, so a wait for idle can answer up to one look after its timeout. A Flutter app looks again every 50 ms too, and its looks take no time.

```sh
curl -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"node": {"role": "label", "label": "Loaded"}, "timeout": 2000}' http://127.0.0.1:7528/wait
```

A target that matches more than one node still counts as there; `ambiguous` comes from acting on it. `slate` waits on a selector by reading the tree, checking the selector, and sending `{"changed": <rev>}` until it matches or its own timeout runs out.

## `GET /idle`

Says whether the app has settled: nothing left to draw or animate, and nothing it's still loading. A test waits for it with `POST /wait` and `{"idle": true}` (`wait for idle` in a `.slate` file) instead of sleeping for a guessed time.

```sh
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:7528/idle
```

```json
{
  "idle": false,
  "busy": [
    { "kind": "animation", "message": "an animation is running" },
    { "kind": "loading", "message": "the app is loading the inbox" }
  ]
}
```

`idle` is `true` when `busy` is empty. Each entry in `busy` is one thing still going on, in this order:

| `kind` | What it means |
| --- | --- |
| `frame` | A frame was waiting to be drawn: a view changed and the window hadn't drawn it yet. It's drawn by the look, so the next look usually finds it gone. |
| `animation` | The app keeps asking for frames, as an animation does. |
| `node` | A node in the tree is [`busy`](#nodes). The message names it: `ProgressIndicator "Loading" (id "inbox") at 0,40 is busy`. |
| `loading` | The app marked something it's loading, by name. |

`message` is for people. A client ignores a `kind` it doesn't know and still counts the entry as busy.

A GPUI app answers it like this:

- **Frames.** GPUI keeps whether a window needs a frame to itself, so the server asks the window for two frames, 40 ms apart, the way the display asks for one: without marking the window to redraw. A window draws only when something is waiting. GPUI numbers each frame it draws in its record of the accessibility tree, and the server counts them. Drawn on the first ask only is `frame`; drawn again by the second is `animation`. 40 ms is longer than the 30 frames a second GPUI keeps a window that isn't key to, so an animation's next frame is due by then. Something that redraws now and then, like a text cursor blinking every 500 ms, makes a look busy only when a redraw falls in its 40 ms; a wait for idle looks again and finds a quiet one.
- **Nodes.** The tree as [`GET /tree`](#get-tree) reads it. GPUI's own nodes never say `busy`, so on a GPUI app only a web view's nodes do, from `aria-busy`.
- **Loading.** What the app marked with `slate::loading`, held while the work it spawned runs:

  ```rust
  cx.spawn(async move |this, cx| {
      let _loading = slate::loading("the inbox");
      let messages = fetch_inbox().await;
      this.update(cx, |inbox, cx| inbox.show(messages, cx))
  })
  .detach();
  ```

  The mark ends when the value is dropped. The window can be still, with nothing to draw, while a fetch is on its way; only the app knows that, so an app marks each load a test should wait for.

A look takes about 40 ms. It doesn't change the app: it draws only what the app was waiting to draw.

A Flutter app answers it from its scheduler, and a look draws nothing and takes no time:

- **Frames.** `frame` when the scheduler has a frame scheduled or is drawing one (`SchedulerBinding.hasScheduledFrame`, `schedulerPhase`): a widget changed and the next frame hasn't drawn it yet. The device draws it at its next vsync, so the next look usually finds it gone. An app in the background draws no frames and schedules none.
- **Animations.** `animation` when a ticker is running (`SchedulerBinding.transientCallbackCount`): an `AnimationController`, a scroll that's still moving, a progress indicator that spins until it's taken away. A ticker that `TickerMode` mutes, as on a route that's covered, doesn't count. An `animation` look doesn't say `frame` as well. On iOS a text cursor fades in and out with a ticker that never stops, so while the server serves it sets `EditableText.debugDeterministicCursor`, a plain static in every build: a focused field's cursor stays shown instead of blinking, and shots of it are the same each time.
- **Nodes.** None: Flutter has no busy flag, so no Flutter node is [`busy`](#nodes).
- **Loading.** What the app marked with `SlateLoading` from `package:slate_flutter`, while the work runs:

  ```dart
  final messages = await SlateLoading.during('the inbox', fetchInbox());
  ```

  or, for work that ends somewhere else, `final loading = SlateLoading('the inbox');` and `loading.done()` when it's done.

## `GET /shot`

Returns a PNG of the window as it is now, in device pixels.

```sh
curl -H "Authorization: Bearer $TOKEN" -o shot.png http://127.0.0.1:7528/shot
```

The body is `image/png`. The header `Slate-Scale` gives the pixels per point, so `slate` can scale the image to points as it does for a `shot` step today. A GPUI app built with the `render` feature draws the window as it does for `slate shoot`; one built without it, or whose render fails, takes the window with `screencapture -l` from inside the app, and answers `501 unsupported` only when that fails too. A Flutter app draws its root layer, which leaves out platform views such as web views and maps; they come out blank.

## `GET /permissions`

Reads the state of each permission Slate knows, the eight names [environments.md](environments.md#permissions) lists. A Flutter app answers it as soon as `SlateServer.start()` has run, so before the app signs in or shows its first screen. A GPUI app's server doesn't have it, and a `slate_flutter` older than this endpoint answers `404 no_endpoint`.

```sh
curl -H "Authorization: Bearer $TOKEN" http://127.0.0.1:7528/permissions
```

```json
{
  "permissions": {
    "camera": { "declared": true, "key": "NSCameraUsageDescription", "state": "not-asked" },
    "notifications": { "declared": true, "key": null, "state": "provisional" },
    "photos": { "declared": false, "key": "NSPhotoLibraryUsageDescription", "state": "not-asked" }
  }
}
```

Every name is there, in the order `camera`, `microphone`, `photos`, `location`, `notifications`, `contacts`, `calendar`, `bluetooth`. Each entry has:

- `key`: what the app declares for the permission on this OS version, the [table in environments.md](environments.md#permissions) gives it. On iOS, the `Info.plist` usage key, such as `NSCameraUsageDescription`; on Android, the manifest permission, such as `android.permission.CAMERA` (`READ_MEDIA_IMAGES` or `READ_EXTERNAL_STORAGE` for `photos` by version). `null` when there's nothing to declare: `notifications` on iOS, and on Android a permission the version has no prompt for.
- `declared`: whether the app as built declares `key`, read at run time: on iOS, from its own `Info.plist`; on Android, from the `requestedPermissions` of its merged manifest. `true` when `key` is `null`.
- `state`, one of:

| State | iOS | Android |
| --- | --- | --- |
| `not-asked` | The framework's `notDetermined` | Never: see `not-granted` |
| `granted` | `authorized`; `authorizedWhenInUse` or `authorizedAlways` for `location`; `ephemeral` for `notifications` | `checkSelfPermission` is `PERMISSION_GRANTED`, or the OS version has no prompt for it (`notifications` before Android 13, `bluetooth` before 12) |
| `not-granted` | Never | Anything else |
| `denied` | `denied` | Never: see `not-granted` |
| `provisional` | `notifications` only, `provisional` | Never |
| `limited` | `photos` and `contacts` with `limited`, `calendar` with write-only access | Never |
| `restricted` | `restricted`, which parental controls or a device profile set | Never |
| `unavailable` | The framework didn't load, or answered a value this server doesn't know | Never |

An Android app can only tell granted from not: the OS gives it no way to tell a permission it never asked from one the user turned down. Slate tells those apart with `dumpsys package`, as [environments.md](environments.md#reading-the-state) says. On Android each entry also has `rationale`, from `shouldShowRequestPermissionRationale`: `true` after the user turned the prompt down once, without "don't ask again". It's a hint for a person reading the answer, and left out while the app has no activity.

On iOS the package loads AVFoundation, Photos, Contacts, EventKit, CoreLocation and CoreBluetooth when it first reads them, rather than linking them, and on Android its manifest asks for nothing. Adding `slate_flutter` to an app adds no permission, usage key or privacy API to it.

## `POST /permissions`

Makes the app's own request for one permission, the one a user would see, and answers once the prompt is answered.

| Field | Meaning |
| --- | --- |
| `request` | The permission's name, one of the eight. Required. |
| `provisional` | `true` asks iOS for provisional notifications, which shows no prompt, so the answer comes at once. Only for `notifications` on iOS; anywhere else it's `400 bad_request`. |
| `timeout` | Milliseconds to wait for the prompt's answer, `30000` when it's left out and at most `120000`. When it runs out the answer is `408 timeout`, with the message `camera's prompt wasn't answered after 30000 ms`. |

```sh
curl -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"request": "camera"}' http://127.0.0.1:7528/permissions
```

The answer has the same shape as [`GET /permissions`](#get-permissions), with only the permission asked for, read after the prompt was answered:

```json
{ "permissions": { "camera": { "state": "granted" } } }
```

- A permission that needs no prompt answers at once with its state: one already decided on iOS, which shows no prompt a second time, one already granted on Android, and one the Android version has no prompt for.
- While the prompt is up the request holds the [queue](#requests), so other requests wait behind it. Answer the prompt from the computer with an OS touch ([How `slate drive` uses it](#how-slate-drive-uses-it)).
- A request for a permission whose prompt is already up from an earlier request that timed out doesn't ask again; it waits on the same prompt.
- On Android, `location` asks for fine and coarse location together, since Android 12 ignores a request for fine alone, and `photos` asks for `READ_MEDIA_IMAGES` from Android 13 and `READ_EXTERNAL_STORAGE` before it. The request goes through the app's activity; an app without one gets `422 failed`.
- A permission the app doesn't [declare](#get-permissions) gets `422 failed` naming what to add, and the OS is never asked: iOS stops an app that asks without the usage key, and Android answers denied without a prompt. The message is `the app doesn't declare camera; add NSCameraUsageDescription to its Info.plist` on iOS, and `the app doesn't declare camera; add <uses-permission android:name="android.permission.CAMERA" /> to AndroidManifest.xml` on Android.
- On a platform other than Android or iOS, both endpoints answer `501 unsupported`.

## `GET /overlay` and `POST /overlay`

The overlay `slate pick --to` and `slate record --to` work through, on a server whose [`GET /info`](#get-info) says `"overlay": true` (a Flutter app with this `slate_flutter`). The app draws it over itself and watches each touch; `slate` names the nodes, writes the lines and says what the overlay shows. A GPUI app draws its own overlay when `slate pick` or `slate record` launches it, and doesn't serve these.

`POST /overlay` turns it on or off and sets what it shows. Both fields are optional:

```json
{
  "mode": "record",
  "show": {
    "frame": { "x": 20, "y": 100, "width": 200, "height": 48 },
    "selector": "#add",
    "about": "Button \"Add\" · unique",
    "states": "enabled",
    "hint": "Recorded: tap #add"
  }
}
```

| Field | What it is |
| --- | --- |
| `mode` | `pick`, `record` or `off`. Answers `{"mode": …}`. An app with no `Overlay` in its widgets gets `422 no_overlay`. |
| `show` | What the overlay shows: an outline at `frame` (in points), and a card with the `selector`, `about`, `states` and `hint` lines, each left out when it's not given. It replaces what was shown. |

The card has a Done button, and Use app (pick) or Check (record). In pick, touches stop at the overlay unless Use app is on; in record they go on to the app, except the one touch after Check. The card sits at the bottom, over the keyboard when it shows, or at the top when the outline is in the lower half. Its nodes are in the tree, inside the node with id `slate-pick-overlay`, which `slate` leaves out of what it names.

`GET /overlay` answers the mode and what happened since the last read, each event handed over once, at most 4000 kept:

```json
{ "mode": "record", "events": [
  { "kind": "down", "pointer": 1, "x": 120.0, "y": 124.0, "ms": 52011, "app": true, "nodes": [ … ] },
  { "kind": "up", "pointer": 1, "x": 120.5, "y": 124.0, "ms": 52090, "app": true, "nodes": [ … ] }
] }
```

| `kind` | What happened |
| --- | --- |
| `down`, `up` | A finger went down or came up, at `x`, `y` in points, `ms` milliseconds on the app's clock. `app` says whether the app got it. `nodes` is the tree as the finger found it: read before the app's next frame, so an `up` has the tree from before the app answered the touch. |
| `move` | A finger moved: `pointer`, `x`, `y`, `ms`. |
| `cancel` | The OS took the touch back: `pointer`. |
| `check` | The touch after Check came up, with where it went down and the tree there. The app didn't get it. |
| `text` | The focused text field's text changed, from the keyboard: the field's `ref`, its text `before` and its `value` now, and the tree's `nodes`. A field that hides its text never says. |
| `done` | Done was pressed. |

A touch that goes down on the card is the overlay's and isn't sent. The overlay turns itself off after 10 s with no `GET /overlay`, so it doesn't stay up after `slate` quits.

## Errors

Every error is a JSON body with an HTTP status:

```json
{ "error": { "code": "no_node", "message": "no node is \"archive\"" } }
```

`code` is for programs and stays the same across versions. `message` is for people and may change.

| Status | `code` | Cause | Fix |
| --- | --- | --- | --- |
| 400 | `bad_request` | The body isn't JSON, a field is unknown or wrong, or the act form is a step that has its own endpoint. The message names the field. | Fix the request. If the field is new, the server is older than the client. |
| 401 | `unauthorized` | No `Authorization` header, or the wrong token. | Send the token the app was launched with, or the one a debug build printed in its serving line. |
| 403 | `forbidden` | The `Host` isn't loopback, or the request has an `Origin`. | Request `127.0.0.1` without an `Origin` header. |
| 404 | `no_endpoint` | No such path, or the wrong method for it. | Use an endpoint on this page. |
| 404 | `no_node` | The target matches no node. | Wait for it with [`POST /wait`](#post-wait), or check the tree. |
| 404 | `no_window` | No open window has the title or id [`?window=`](#windows) or a `close_window` names. The message lists the open windows. | Wait for it with `POST /wait` and `window`, or name one the message lists. |
| 408 | `timeout` | A wait ran out, or a permission's prompt wasn't answered in time. | Wait longer, check the target, or answer the prompt. |
| 409 | `ambiguous` | The target matches several nodes, or a window's title is several windows'. The message lists them. | Add a role, label or id, or send a `ref`; name the window by its id. |
| 409 | `stale` | The `ref` is from an older tree and the server can't vouch for it. | Read the tree and pick again. |
| 413 | `too_large` | The body is over 1 MiB. | Send less. |
| 422 | `no_action` | The node doesn't have that action. | Check its `actions`. A click at its middle may work where a press doesn't. |
| 422 | `disabled` | The node is disabled. | Wait for it to be enabled. |
| 422 | `out_of_view` | The node's middle is outside the window or scrolled out of a scroll area. | `show` it or scroll to it first. |
| 422 | `no_overlay` | `POST /overlay` on an app that has no `Overlay` to draw in, such as one without a `WidgetsApp`. | Build the app with a `MaterialApp`, `CupertinoApp` or `WidgetsApp`. |
| 422 | `failed` | The app turned the action down, such as a menu item that's disabled or not there, or couldn't ask for a permission. The message says why. | Read the message. |
| 501 | `unsupported` | This server doesn't do that act form, can't take a shot, or runs where there are no permissions to read. | Check `act` in [`GET /info`](#get-info). |
| 500 | `internal` | The server failed. | Report it with the message. |

## How `slate drive` uses it

Steps files stay as they are. `slate drive` launches the app with a token, a port and, for a GPUI app, `SLATE=1` and `SLATE_SIZE`, waits for `GET /info` to answer, waits `--wait`, then sends each step:

| Step | Goes to |
| --- | --- |
| `key`, `type`, `click`, `move`, `scroll`, `drag`, `menu`, `resize`, `press`, `focus` | `POST /act`, with the step as the body |
| `scroll`, over a node or `until` one shows, to a server that lists `scroll_node` but not `scroll` | `POST /act` with `{"scroll": {"node": {"ref": …}, "direction": …}}` a page at a time, reading `GET /tree` before each page and waiting on `{"changed": <rev>}` until the page stops moving. `ticks` are that many pages, `dx` and `dy` the nearest whole number of the node's pages (at least one), and `to` an edge pages until the node loses that scroll action. An `until` pages toward its node, back the other way once it can't go further, and sends `{"show": {"ref": …}}` once the node is in the tree but out of view. A scroll at a point is an error before anything plays |
| `menus` | `POST /act`; `slate` saves the answer's `menus` as `<out>/<name>.json` |
| `until` | `POST /wait` with its `node` and `timeout`. One with a selector or a [condition](../README.md#checks) reads `GET /tree` and checks it on the computer, then sends `{"changed": <rev>}` (at most 250 ms) and reads again, until it holds or the step's `timeout` runs out |
| `idle` | `POST /wait` with `{"idle": true, "timeout": …}`. On a server whose `GET /info` doesn't say `"idle": true`, the step is an error before anything plays. So are `wait_for_window`, `close_window` and `in_window` on one that doesn't say `"windows": true` |
| `expect` | `GET /tree`, checked on the computer |
| `wait_for_window` | `POST /wait` with `{"window": …, "gone": …, "timeout": …}`, about the main window |
| `close_window` | `POST /act`: with no `window`, to the window the block it's in names |
| `in_window` | Not a request: its `steps` go with [`?window=`](#windows) naming its `window`, so their tree, shots, compares and selectors are that window's |
| `wait` | Nothing: `slate` sleeps |
| `shot` | `GET /shot`; `slate` saves it as `<out>/<name>.png`, scaled to points |
| `tree` | `GET /tree`; `slate` saves its `nodes` as `<out>/<name>.json`, without `rev` and `window` |
| `accessibility` | `GET /tree`, `GET /shot` and `POST /act` with `{"key": "tab"}` and `{"focus": …}`, checked on the computer ([accessibility checks](accessibility-checks.md)) |
| `back`, `home`, `tap_os`, and a step with `"os": true` | Never the server: [touches the OS sends](#touches-the-os-sends) |

After a step that goes to `POST /act`, or a touch the OS sends, `slate` sends `POST /wait` with `{"idle": true, "timeout": 2000}` before the next step, when `GET /info` says `"idle": true`: [settle after every step](../README.md#settle-after-every-step). The timeout is `[timeouts] settle` in slate.toml, and no longer than what's left of the test's own timeout. A `408 timeout` there doesn't fail the step; it becomes a warning on the test naming the steps and what was still busy, and the time spent waiting is the step's `settle_ms` in the report. `[run] settle = false`, or `settle off` in a test, leaves the wait out.

When the steps are done or one fails, `slate` writes the [run report](../README.md#run-reports) and stops the app.

`slate drive -- <app>` sets `SLATE_STEPS` and `SLATE_OUT` too, and plays over the server only when the steps file has no selector in a scroll's `until` or a choose's `option`. An app launched with `SLATE_TOKEN` that serves skips `SLATE_STEPS`; one that doesn't serve, a release build or one built with an older `slate`, plays the steps itself as before. `slate` drives whichever answers first, and a test the app played itself says in the report that it has no step times or failure shot, and no recording.

### Touches the OS sends

On a connection made with `slate connect --android`, `--simulator` or `--ios`, `slate` can touch the phone itself, from the computer: through slate's injector on Android, `idb ui … --udid <udid>` on the iOS simulator and CoreDevice's HID service on a real iPhone. None of them moves the computer's cursor or takes its keyboard. That way a step reaches what the app's server can't: a permission prompt, a system dialog, the keyboard, a native view, and the Back and Home buttons. Nothing about it runs in the app, and the server needs no new form.

On Android, the first touch of a connection starts slate's injector on the device, and every touch after it goes to that one process. The injector is a small dex that `slate` carries inside itself. `slate` pushes it to `/data/local/tmp/slate-injector-<hash>.dex` once, and starts it with `adb shell app_process`. It injects each touch and key through Android's `InputManager`, the way `input` does, and `slate` talks to it over `adb forward` on a local socket. It stops when `slate` lets go of it, or 30 s after it starts if `slate` never reaches it. `slate procs` lists it. When the `slate` that started it is killed, the next `slate` command stops it on the device and removes the forward.

When the injector can't start, `slate` says why on stderr and sends each touch with `adb -s <serial> shell input`, as the table's second column shows. When the injector goes away during a run, the touches after it use `input` too. A touch the injector may have played before it went away is never sent again: that step fails.

| Step | What the injector plays on Android | What `slate` sends without it |
| --- | --- | --- |
| `back`, `home` | `KEYCODE_BACK`, `KEYCODE_HOME`, a key press | `input keyevent KEYCODE_BACK`, `KEYCODE_HOME` |
| `{"click": {…, "os": true}}`, `press` | a tap at the place, `count` times, 80 ms apart. Only the left button with no modifiers | `input tap` at the place, `count` times |
| `{"long_press": {…, "os": true}}` | a touch held still at the place for `duration` ms (default 800) | `input swipe` from the place to itself for `duration` ms |
| `{"drag": {…, "os": true}}` | a touch moved from `from` to `to` or `from` + `by` for `duration` ms (default 300), a move every 5 ms. No modifiers | `input swipe` over the same path and time |
| `{"scroll": {…, "dy": 200, "os": true}}` | a touch moved from the place, or the window's middle, by `-dx`, `-dy` points over 500 ms, kept on the screen. Only `dx` and `dy` | `input swipe` over the same path and time |

On the simulator `slate` finds the UDID of the connection's `--device` with `xcrun simctl list devices`, the booted one when it is `booted`, and sends:

| Step | What `slate` sends on the iOS simulator |
| --- | --- |
| `back` | `idb ui swipe --duration 0.3 0 <h/2> <0.6 w> <h/2>`: a swipe in from the left edge, which pops a navigation stack. iOS has no Back button |
| `home` | `idb ui button HOME` |
| `{"click": {…, "os": true}}`, `press` | `idb ui tap` at the place, `count` times. Only the left button with no modifiers |
| `{"long_press": {…, "os": true}}` | `idb ui tap --duration <s>` at the place, for `duration` ms (default 800) |
| `{"drag": {…, "os": true}}` | `idb ui swipe --duration <s>` from `from` to `to` or `from` + `by` (default 300 ms). No modifiers |
| `{"scroll": {…, "dy": 200, "os": true}}` | `idb ui swipe` from the place, or the window's middle, by `-dx`, `-dy` points over 500 ms, kept on the screen. Only `dx` and `dy` |

idb comes from `brew install facebook/fb/idb-companion && pipx install fb-idb`; when `slate` can't run it, the step fails and says how to install it.

On a real iPhone, with `--ios`, `slate` reaches a worker at the first touch, and starts one when none is running. The worker is `crates/slate-cli/src/touch/iphone_hid.py`, run from a Python 3.13 environment with pymobiledevice3 11.41.2 that `slate` installs with `uv` into `~/.slate/iphone` the first time, as `<env>/bin/python iphone_hid.py <udid> <socket> <idle seconds>`. It opens a userspace tunnel to the phone (`UserspaceRsdTunnel`, no root; it needs iOS 17), checks that the developer disk image is mounted, opens a touch session (`touch_session`: a media stream, without which backboardd drops the touches) and listens on `~/.slate/iphone/hid-<udid>.sock`. `slate` asks `{"op": "hello"}` first, and gets the screen's upright size in points; when the disk image isn't mounted, `slate` mounts it with `xcrun devicectl device info ddiServices --device <udid> --auto-mount-ddis` and starts the worker again, and when the tunnel can't be opened it reads the phone's `osVersionNumber` from `xcrun devicectl list devices` to say whether the phone is too old. Then it sends one JSON request a line and reads one answer a line. The worker's stderr goes to `connections/logs/iphone-hid-<udid>.log`.

A phone below iOS 27, whose HID service doesn't take touches from the computer, is touched through WebDriverAgent instead (appium's, pinned to a release), which the worker runs with `xcodebuild test-without-building` from the phone's build in `~/.slate/iphone/wda/<udid>` and reaches over the tunnel at port 8100, one HTTP request a connection. When there's no build its hello answers `{"error": "…", "wda": true}`; `slate` then fetches the source into `~/.slate/iphone/wda/src` with `git` and builds it with `xcodebuild build-for-testing -allowProvisioningUpdates`, signed by the team `SLATE_IOS_TEAM` names or else the one team of the Mac's Apple Development certificates, and starts the worker again. The hello's `"touch"` says which is in use, `"hid"` or `"wda"`; through WebDriverAgent places are points of the screen as it's turned, not HID places. Taps, drags and long presses are W3C pointer actions, `home` is `/wda/homescreen`, keys go through `/wda/keys`, `elements` reads `/source`, and whether the phone is locked comes from `/wda/locked`.

Through WebDriverAgent the hello also says the `xcodebuild` that runs it, `"runner": {"pid": …, "started": …, "command": […]}` (started in seconds since 1970), and `slate` lists it with its processes as part of the worker: it runs in a process group of its own, so a worker killed outright leaves it running, and the next `slate` command stops it.

The worker is kept warm: it stays running after `slate` exits, `slate procs` lists it, and the next run reaches it through its socket in milliseconds. It stops after 10 minutes with no `slate` connected, when the phone stops answering (it asks every 15 s when nothing else does), and on `slate procs --clean`. A request gets 30 s; one that fails or times out stops the worker, and the next touch starts another. The worker logs the signal that stops it, and each new worker adds to the log (started afresh past 1 MB), so why the last one stopped is still there.

Before a tap, drag or key the worker reads SpringBoard's notify state for `com.apple.springboard.lockstate` and `com.apple.springboard.hasBlankedScreen` (iOS 27.2 or later; through WebDriverAgent, `/wda/locked`; iOS 27 and 27.1 are touched without the check). When either is set it answers `{"error": "…", "locked": true}` instead of touching: iOS would drop the touch or give it to the lock screen while the app, suspended, stops answering. `slate` fails the step with that error and keeps the worker. Buttons go either way.

| Step | What `slate` sends on a real iPhone |
| --- | --- |
| `back` | a drag in from the left edge at half the height to 60% of the width over 300 ms, as on the simulator |
| `home` | `{"op": "button", "page": 12, "code": 64, "hold": 0.05}`: the Home button, HID consumer page `0x0C`, usage `0x40` |
| `{"click": {…, "os": true}}`, `press` | `{"op": "tap", "at": [x, y], "count": n}`: a 50 ms contact, `count` times 80 ms apart |
| `{"long_press": {…, "os": true}}` | `{"op": "drag", "from": p, "to": p, "ms": duration}`: a contact held without moving |
| `{"drag": {…, "os": true}}`, `scroll` | `{"op": "drag", …}`: a contact moved every 25 ms, then a release |

The places in requests are the touchscreen's own, 0..65535 across and down the upright screen. `slate` reads how SpringBoard is turned (`{"op": "orientation"}`, `getInterfaceOrientation`) before each touch, turns the point upright (upside down `(w − x, h − y)`, home button on the right `(w − y, x)`, on the left `(y, h − x)`, `w` and `h` upright) and scales it: `round(x × 65535 / w)`. `tap_os` reads the phone's screen through the worker too, as the table below says.

`{"tap_os": "Allow"}` (or `{"tap_os": {"label": "Allow", "timeout": 5000}}`) taps what the OS draws over the app, found by its label on the OS's screen rather than in `GET /tree`:

| | Android | iOS simulator | Real iPhone |
| --- | --- | --- | --- |
| Reads the screen with | `uiautomator dump /data/local/tmp/slate-ui.xml`, then `cat` it | `idb ui describe-all --udid <udid> --json` | the worker's `{"op": "elements"}`: the frontmost app's tree from the accessibility daemon (`remoteAXService`) from iOS 27, WebDriverAgent's `GET /source?format=json` below it |
| Labels | each node's `text` and `content-desc`, XML entities undone | each element's `AXLabel` | each element's accessibility label |
| Place | `bounds="[x1,y1][x2,y2]"`, device pixels | `frame` `x`, `y`, `width`, `height`, points | `[x, y, width, height]`, points of the screen as it's turned |
| Taps with | the injector (or `input tap`) at the middle | `idb ui tap` at the middle | the worker's `tap` at the middle |

A label matches whole, ignoring case, with whitespace runs as one space and `’` as `'`; elements with no size are skipped, and the first match on the screen wins. `slate` reads the screen every 100 ms until the label shows or `timeout` (default 10 000 ms) passes. Once it shows, `slate` waits 1 s (`OS_SETTLE`) for the prompt to settle, reads the screen again and taps where the label is then. If it never shows, the step fails, listing up to 20 labels the OS shows instead.

For each one but `home`, `slate` reads the screen's size: on Android in pixels from the injector, or from `dumpsys window displays` (its `cur=`) without it, on the simulator in points from `idb describe --json` (`screen_dimensions`), taken upright, and on an iPhone in points from the worker, as it's turned. For each one but `back` and `home` it reads `GET /tree` too and finds the place in window points as it does for any step. On Android it turns that into device pixels with the tree's `window`: `((x + px) * scale, (y + py) * scale)`. On iOS, whose touches are in points like Flutter's logical pixels, it is `(x + px, y + py)`. A place outside the window's view or off the screen fails without touching anything.

A step without `"os"` goes to the server first. It goes to the OS instead only when the server can't have run any of it:

- `GET /info`'s `act` doesn't list its form, which would get `501 unsupported`;
- or the server answers `501 unsupported`, `422 no_action` or `422 out_of_view`.

Any other answer stands, `disabled` and `failed` among them, and so does one that never came, since the app may have run the gesture. Only a gesture the OS can play falls back: a left click with no modifiers, `press`, `long_press`, a drag without modifiers and a scroll by `dx` or `dy`. Without an Android, simulator or iPhone connection, `back`, `home` and a step with `"os": true` are errors before anything plays.

## Versions

`protocol` in [`GET /info`](#get-info) is `1`. A server adds endpoints, act forms, fields in a response and optional fields in a request without changing it. Anything that would make a client that knows version `1` act wrongly is a new number: a removed or renamed field, a new meaning for a field, or a new required field. `slate` refuses to drive a server whose `protocol` it doesn't know, and says which versions it knows. Because a server refuses fields it doesn't know with `400 bad_request`, a client newer than the server learns that, rather than having its request partly ignored.

## Launching store builds with a token

An App Store build on iOS took the launch environment from the computer, shown in this section, so the rules work in a production iOS build. A TestFlight build and a Play build haven't been launched this way yet; the proof tasks on a real iPhone and an Android emulator do that.

**iOS, App Store build, run on a real iPhone on 14 December 2026.** Firefox 162.0 from the App Store, signed for distribution and without `get-task-allow`, was launched from a Mac (Xcode 27.2, `devicectl` 651.32) with a variable Apple's Objective-C runtime reads at start:

```sh
xcrun devicectl device process launch --device <udid> --terminate-existing --console \
  -e '{"OBJC_HELP":"YES","OBJC_PRINT_OPTIONS":"YES"}' org.mozilla.ios.Firefox
```

Its output, streamed back by `--console`, began with the runtime's own lines, which a launch without `-e` doesn't print:

```text
objc[5809]: Objective-C runtime debugging. Set variable=YES to enable.
objc[5809]: OBJC_HELP is set
objc[5809]: OBJC_PRINT_OPTIONS is set
```

So the launch environment reaches a store-signed app. The same launch of Clock Tower 1.3.0 (15), a store install not built on this Mac (the device doesn't say whether from TestFlight or the App Store), printed the same lines. TestFlight builds carry the same distribution signing as App Store ones, without `get-task-allow`, so the same path is expected to work. An app reads the variable with `ProcessInfo.processInfo.environment` or Dart's `Platform.environment`.

**Android, Play build: not run yet.** `am start` passes extras to any exported activity whatever the build, and the launcher activity is always exported. Nothing in that path depends on the app being debuggable, which only `run-as` and the debugger need. The release proof on an emulator checks it.

## Limits

- **Release on the iOS simulator is a converted iPhone build.** Flutter builds no release or profile apps for the simulator, and the release engine's simulator slice can't run release (AOT) Dart code. [`scripts/ios-sim-release.sh`](../scripts/ios-sim-release.sh) builds the example (or the app named with `--project` or `--app`) for iPhone in release, relabels each binary for the simulator, gives the app and its extensions keychain entitlements the way Xcode's simulator builds carry them, and adds a small framework that gives Impeller the simulator builds of the engine's shaders. Its header says why each step is needed. It needs an Apple silicon Mac and a simulator that runs arm64 apps, and it pairs shader libraries by engine revision, so a new Flutter release may need it updated. Profile builds aren't converted.
- **iOS devices over USB only.** `iproxy -n` connects to a phone over Wi-Fi, but it hasn't been checked that this reaches the phone's loopback rather than its Wi-Fi address, which the server doesn't answer on.
- **Sandboxed Mac apps.** A Mac app in the App Sandbox, which every Mac App Store app is, can't listen without the `com.apple.security.network.server` entitlement. Flutter's macOS template has it only in `DebugProfile.entitlements`, so a release Flutter Mac app can't serve without a change this design rules out. Flutter on macOS isn't a target; GPUI apps aren't sandboxed.
- **A process on the same Mac.** On macOS any process running as the same user can launch an app with a token of its own and drive it, as it can already run the app's binary. The token keeps other users' processes and other apps' requests out, not the user's own programs.
- **The token is on the command line.** `devicectl`'s `-e` and `adb shell am start` put it in those tools' arguments, which other processes of the same user on the Mac can read while they run. The token is good for one launch only.
- **Flutter platform views.** Web views and maps aren't in a Flutter shot, and their contents aren't in the semantics tree.
- **One window.** The tree, shots and points belong to the app's main window: the one passed to `slate::attach` in a GPUI app, and the implicit `FlutterView` in a Flutter app.
