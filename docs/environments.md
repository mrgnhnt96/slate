# Test environments

The rules for named test environments: what a test needs the app to have before it starts (its permissions, its build and the device it's on), how `slate drive --env <name>` sets that up, and what it does when it can't.

None of this is built yet. This page is the spec the work to come builds to: the Flutter package reads and requests permissions, `slate.toml` takes environments and the run keeps a record, and each platform (Android emulator, iOS simulator, real iPhone, Mac) sets the states. Where this page and the code disagree, one of them is a bug.

**Contents:** [An environment](#an-environment) · [Needs and provides](#needs-and-provides) · [Permissions](#permissions) · [Which key the app declares](#which-key-the-app-declares) · [Reading the state](#reading-the-state) · [Reaching a state](#reaching-a-state) · [Reinstalling](#reinstalling) · [Builds and devices](#builds-and-devices) · [A build from a URL](#a-build-from-a-url) · [Setup, in order](#setup-in-order) · [The record](#the-record) · [The Mac](#the-mac) · [What Slate never does](#what-slate-never-does)

## An environment

An environment is an `[env.<name>]` table in `slate.toml`. `slate drive --env <name>` sets the device up as it says before the first test, and stops before the first test when it can't:

```toml
[env.first-launch]
device = { simulator = "iPhone 16" }
app = "com.example.app"
build = "build/ios/iphonesimulator/Runner.app"
permissions = { camera = "not-asked", notifications = "provisional", photos = "limited" }
reinstall = "if-needed"
provides = ["fresh-install", "camera-unasked"]

[env.android-denied]
device = { android = "emulator-5554" }
app = "com.example.app"
permissions = { camera = "denied", notifications = "granted" }
```

| Key | Default | What it is |
| --- | --- | --- |
| `device` | none: required | The device the run uses, one of `{ android = "<serial>" }`, `{ simulator = "<udid or name>" }`, `{ ios = "<udid>" }` or `{ mac = true }`, the devices `slate connect` takes with `--serial`, `--device`, `--udid` and `--mac`. |
| `app` | none: required | The app's package (Android) or bundle id (iOS, Mac). |
| `build` | none: use what's installed | The build to install, in any of the [build formats](#build-formats) (`.apk`, `.aab`, `.apks`, `.app`, `.ipa`, `.zip`, `.tar.gz`, `.dmg`), read from the file's folder, or an https URL to fetch it from ([A build from a URL](#a-build-from-a-url)). See [Builds and devices](#builds-and-devices). On the Mac, the app to launch, as after `slate connect --mac --`; without it, `slate.toml`'s `[app]`. |
| `permissions` | `{}`: leave every permission as it is | Each [permission name](#permissions) and the [state](#states) it has to be in. A permission the table leaves out is neither read nor changed. |
| `reinstall` | `"never"` | `"if-needed"` lets Slate delete the app and install it again when nothing cheaper reaches a state. See [Reinstalling](#reinstalling). |
| `provides` | `[]` | The needs this environment meets, as [needs and provides](#needs-and-provides) describes. |

- An environment's name is letters, digits, `-` and `_`, like a tag's.
- `slate.local.toml` takes `[env.<name>]` tables too, for one person's devices and builds. A key there wins over the same key in `slate.toml`'s table of that name. As with `[vars]`, it only fills in environments `slate.toml` declares: a table only in the local file is an error, `no such environment`. `slate config --env <name>` prints the environment and where each key came from.
- `--env` takes one environment, on one device. With `--parallel` above 1 it is refused.
- Without `--to`, `slate drive --env` connects to the environment's device and app itself, as `slate connect` would (on the Mac, launching `build` or `slate.toml`'s app), and disconnects when the run ends. With `--to`, the connection's device and app must be the environment's, or the run stops before anything plays.
- An unknown key, permission name or state is an error when the file is read, before anything plays. `slate env check` finds these, and a `build` that isn't there or doesn't answer, without a device.

### States

| State | Means | Where |
| --- | --- | --- |
| `not-asked` | The app has never asked. Its next request shows the OS's prompt. | Android, iOS, Mac |
| `granted` | The user allowed it. | Android, iOS |
| `denied` | The user refused it for good: the app's next request answers "denied" without a prompt. | Android, iOS |
| `provisional` | Notifications delivered quietly, without the user ever having been asked. | iOS `notifications` only |
| `limited` | Access to the photos the user picked, rather than the whole library. | iOS `photos` only |

`provisional` on any permission but `notifications`, `limited` on any but `photos`, or either of them on Android, is an error when the file is read.

## Needs and provides

A test says what it needs from the environment, and an environment says what it provides. A test whose needs the run's environment doesn't all provide is skipped, and the report names the need: `skipped: needs camera-unasked, which env first-launch doesn't provide`. A run without `--env` provides nothing, so every test with a need is skipped. Tests without needs run as they do today.

In a `.slate` file the needs go after the test's name and tags, before any `for row in`:

```text
test "asks for the camera on first scan" @scan needs fresh-install, camera-unasked {
  tap #scan
  tap os "Allow" within 10s
  wait for text(#camera) == "Camera: on"
}
```

A need is letters, digits, `-` and `_`, as a tag is. `--tags` and `--exclude-tags` pick the tests first; needs then skip some of those. A steps file (`.json`) has no needs.

Slate doesn't work out a need from the permissions: `camera-unasked` above is a name the project picked, and the environment provides it because its author listed it. One need is Slate's own, `fresh-install`: the app was installed afresh by this environment's setup and no test that needs `fresh-install` has run since. An environment that lists it in `provides` must have `reinstall = "if-needed"` and a device that can [reinstall](#reinstalling) (not the Mac, and a real iPhone only with `build`), or the file is an error. Setup installs the app afresh when the [record](#the-record) holds no unused fresh install. A test that needs `fresh-install` runs before every other test of the run, and once it has run, the fresh install is used up: a second test that needs it in the same run is skipped (`skipped: needs fresh-install, used up by "asks for the camera on first scan"`), and the next run's setup installs afresh again.

## Permissions

Slate knows these permission names. Any other is an error when the file is read; adding one is a change to Slate.

| Name | iOS `Info.plist` key | Android manifest permission | Mac (`tccutil` service) |
| --- | --- | --- | --- |
| `camera` | `NSCameraUsageDescription` | `android.permission.CAMERA` | `Camera` |
| `microphone` | `NSMicrophoneUsageDescription` | `android.permission.RECORD_AUDIO` | `Microphone` |
| `photos` | `NSPhotoLibraryUsageDescription` | `android.permission.READ_MEDIA_IMAGES` from API 33, `android.permission.READ_EXTERNAL_STORAGE` below | `Photos` |
| `location` | `NSLocationWhenInUseUsageDescription` | `android.permission.ACCESS_FINE_LOCATION` | none |
| `notifications` | none: iOS asks no usage key | `android.permission.POST_NOTIFICATIONS` from API 33 | none |
| `contacts` | `NSContactsUsageDescription` | `android.permission.READ_CONTACTS` | `AddressBook` |
| `calendar` | `NSCalendarsFullAccessUsageDescription` from iOS 17, `NSCalendarsUsageDescription` below | `android.permission.READ_CALENDAR` | `Calendar` |
| `bluetooth` | `NSBluetoothAlwaysUsageDescription` | `android.permission.BLUETOOTH_CONNECT` from API 31 | `BluetoothAlways` |

`location` means while the app is in use, with precise location on Android.

### Android version gates

Below the API level a permission starts at, Android has no prompt for it and the app has it from install:

| Name | From API | Below it |
| --- | --- | --- |
| `notifications` | 33 (Android 13) | Granted from install. Only `granted` is reached; any other state is [not applied](#the-record): `Android API 32 has no notification permission`. |
| `bluetooth` | 31 (Android 12) | Install-time `BLUETOOTH`: only `granted` is reached, as for notifications. |
| `photos` | 33 (Android 13) | `READ_EXTERNAL_STORAGE`, a runtime permission, so every state is reached as above 33, through that permission. |

## Which key the app declares

Slate never changes what the app declares. A permission the environment names that the app doesn't declare is refused, naming the key the developer adds, and the run stops before anything else is set up:

```text
slate: env first-launch: the app doesn't declare camera; add NSCameraUsageDescription to ios/Runner/Info.plist
slate: env android-denied: the app doesn't declare notifications; add <uses-permission android:name="android.permission.POST_NOTIFICATIONS" /> to AndroidManifest.xml
```

The key is the one for the device's OS version, from the [table above](#permissions). `notifications` on iOS has no key to declare, so it is never refused.

## Reading the state

Setup reads each permission's state first, the cheapest way there is, and changes nothing that's already as the environment says. That is what keeps a second run, whose state already matches, from doing anything.

The app's server answers `GET /permissions`, which `slate_flutter` adds to the [protocol](protocol.md) without changing its version (an older `slate_flutter` answers `404 no_endpoint`, and Slate says it's too old). A GPUI app's server doesn't have it: see [The Mac](#the-mac).

```json
{
  "permissions": {
    "camera": { "declared": true, "key": "NSCameraUsageDescription", "state": "not-asked" },
    "notifications": { "declared": true, "key": null, "state": "provisional" },
    "photos": { "declared": false, "key": "NSPhotoLibraryUsageDescription", "state": "not-asked" }
  }
}
```

- `declared` is whether the app's own `Info.plist` or manifest has the key, read by the app at run time; `key` is the one it looked for.
- On iOS, `state` is the OS's own answer: `not-asked`, `granted`, `denied`, `provisional`, `limited`, or `restricted` (parental controls or a profile, which Slate can't change: [not applied](#the-record)).
- On Android the app can only tell `granted` from `not-granted`: Android gives an app no way to tell a permission it never asked from one the user refused for good. Slate tells them apart from `adb shell dumpsys package <package>`, whose runtime permissions line reads `android.permission.CAMERA: granted=false, flags=[ USER_SET|USER_FIXED ]`:

| `granted` | Flags | State |
| --- | --- | --- |
| `true` | any | `granted` |
| `false` | neither `USER_SET` nor `USER_FIXED` | `not-asked` |
| `false` | `USER_FIXED` | `denied` |
| `false` | `USER_SET` only | `denied-once`: refused once, and the app may ask again. No environment asks for it; setup moves it like any other state. |
| any | `POLICY_FIXED` or `SYSTEM_FIXED` | Fixed by the device's policy: [not applied](#the-record). |

## Reaching a state

For each permission whose state isn't the one the environment wants, setup takes the first of these that reaches it:

1. **Go back with the OS's own tool**, when the wanted state is `not-asked`, or when the app has to ask again to reach the wanted state from the one it's in. Slate stops the app first, since revoking a permission kills it.
2. **Have the app ask, and answer the OS's prompt.** From `not-asked`, Slate launches the app and sends `POST /permissions` with `{"request": "camera"}`; the app makes its own request, the way it would for a user, and Slate answers the prompt with [`tap_os`](../README.md#tapping-what-the-os-draws-by-its-label), tapping the OS's allow or deny button. Then it reads `GET /permissions` until the state changes. Permissions are asked one at a time.
3. **Reinstall**, when neither reaches it and `reinstall = "if-needed"`: see [Reinstalling](#reinstalling). With `reinstall = "never"` the permission is [not applied](#the-record), with the reason.

| To | Android emulator or device | iOS simulator | Real iPhone |
| --- | --- | --- | --- |
| `not-asked` | `pm clear-permission-flags <package> <permission> user-set user-fixed`, then `pm revoke <package> <permission>` (below API 30, see below) | `xcrun simctl privacy <udid> reset <service> <bundle id>`, for the services below; reinstall for the rest | Reinstall: a real iPhone has no tool for it |
| `granted` | From `not-asked`: the app asks, Slate taps allow | From `not-asked`: the app asks, Slate taps allow | From `not-asked`: the app asks, Slate taps allow |
| `denied` | `pm clear-permission-flags … user-set user-fixed`, `pm revoke`, then `pm set-permission-flags <package> <permission> user-set user-fixed`, with no prompt (below API 30, through the prompt) | From `not-asked`: the app asks, Slate taps deny | From `not-asked`: the app asks, Slate taps deny |
| `provisional` | Error when the file is read | From `not-asked`: the app asks for notifications with `{"request": "notifications", "provisional": true}`, which shows no prompt | The same as the simulator |
| `limited` | Error when the file is read | From `not-asked`: the app asks for photos, Slate taps the prompt's limit choice ("Select Photos…" before iOS 17, "Limit Access…" from 17), then relaunches the app, which closes the picker that opens with nothing picked: the picker runs in a process of its own whose buttons the screen read can't see | The same as the simulator |

- On Android, setup clears the user flags before every revoke: Android keeps a `USER_FIXED` permission from being granted or asked again, so a revoke alone doesn't reach `not-asked` after the user refused for good. Denying through the prompt once only reaches `denied-once`, which is why `denied` is set with the flags instead.
- Below API 30 (Android 10 and older), `pm` has no `clear-permission-flags` or `set-permission-flags`, and `pm grant` and `pm revoke` leave the user's flags as they are. There setup:
  - takes `granted` back to `not-asked` with `pm revoke` only when the user never answered (a grant from the prompt sets no flag there). Once the user has answered (`USER_SET` or `USER_FIXED`), `not-asked` needs a [reinstall](#reinstalling): `Android API 29's pm can't clear the user's answer`.
  - reaches `denied` through the prompt: the app asks, Slate taps "Deny", the app asks again, and Slate taps "Deny & don't ask again". From `denied-once` the first ask is skipped; from `granted` setup revokes first.
  - reaches `granted` from `denied` with `pm grant`, since the app can't ask again; `USER_FIXED` stays, which a later `denied` uses (a revoke reaches it).
- On the iOS simulator, `simctl privacy` has services for `camera`, `photos`, `location`, `contacts`, `calendar` and `microphone` (its help leaves out `camera`, but it resets it). It has none for `notifications` or `bluetooth`, so returning those to `not-asked` on the simulator needs a reinstall.
- On a real iPhone, `tap_os` reads and taps the phone's screen through its accessibility daemon and CoreDevice's HID service from iOS 27, or through WebDriverAgent from iOS 17 to 26 ([A real iPhone](../README.md#a-real-iphone)), so it reaches every state forward from `not-asked` as the simulator does, and relaunches the app with `xcrun devicectl device process launch` to close the photo picker after the limit choice. Any permission that has already been answered needs a reinstall to change, since the phone has no tool to reset it. The phone has to be on USB: the app serves on the phone's loopback, which `iproxy` reaches only over USB.
- On iOS 18 the first time any app asks for photos, the phone shows an intro ("Privacy for Your Photos") before the prompt: Slate taps its "Continue", then answers the prompt behind it.
- A state of `not-asked` is the OS's. An app that keeps its own note that it asked (to skip its own explainer screen, say) still has that note until its data is cleared, which only a reinstall does. Slate doesn't clear the app's data otherwise.

## Reinstalling

A reinstall deletes the app and installs it again, which takes every permission back to `not-asked` at once. It's the last resort: setup reinstalls only when a wanted state can't be reached by the steps in [Reaching a state](#reaching-a-state), or for [`fresh-install`](#needs-and-provides), and only with `reinstall = "if-needed"`. One reinstall serves every permission that needs it, and it happens once in setup, never before each test.

| Platform | Delete | Install |
| --- | --- | --- |
| Android | `adb uninstall <package>` | `adb install <apk>` (`adb install-multiple` for split APKs), then `adb shell pm clear <package>` |
| iOS simulator | `xcrun simctl uninstall <udid> <bundle id>` | `xcrun simctl install <udid> <app>` |
| Real iPhone | `xcrun devicectl device uninstall app --device <udid> <bundle id>` | `xcrun devicectl device install app --device <udid> <app or ipa>` |

Setup never reinstalls:

- when `reinstall` is `never`, the default. The permission is [not applied](#the-record): `simctl privacy has no notifications service to reset it, and reinstall is never`.
- when nothing was installed and the record and the device already match: a second run whose state matches deletes nothing.
- for a state a reset or the app's own request reaches. Android never needs one for a permission (`pm` reaches every state), only for `fresh-install`.
- on the Mac, which installs nothing (`the Mac installs nothing to reinstall`), or on a real iPhone with no `build` (below).

With no `build`, setup installs the app the device has, copied out before anything is deleted into `$SLATE_HOME/environments/<device>/<app id>.reinstall/`:

- Android: each APK `adb shell pm path <package>` names, with `adb pull`.
- iOS simulator: the `.app` (uninstalling deletes it), from `xcrun simctl get_app_container <udid> <bundle id> app`, with `ditto`.
- A real iPhone gives no copy of an installed app back, so a reinstall there needs `build`. Without one the permission is not applied (`a reinstall on a real iPhone needs build`).

Setup checks the copy is there before it uninstalls, and stops without deleting anything when it isn't. It removes the copy once the app is installed again. When installing again fails, the copy stays, and the error says where.

After a reinstall:

- Android can restore an app's data and its permission answers from a backup when it's installed again, so setup runs `adb shell pm clear <package>` after installing.
- Setup launches the app with the connection's token: on a real iPhone with `xcrun devicectl device process launch` on the port `slate connect` gave it. A connection saved before Slate kept that port is refused before anything is deleted: connect again.
- Setup reads every permission again rather than take `not-asked` as given, and moves whatever is still answered as [above](#reaching-a-state). One still out of reach is not applied: `…, even after a reinstall`.

A reinstall deletes the app's data too. [`[seed]`](../README.md#a-project-file-app-instances-and-parallel-runs) fills only a Mac app instance's `${data}` folder, and the Mac never reinstalls, so setup has no seed to copy back on a device: data a test needs after a reinstall comes from the test.

The iOS keychain outlives an uninstall: whatever the app saved there is still there after a reinstall, on the simulator and on a real iPhone. Setup doesn't reset it, since resetting the simulator's keychain wipes every app's items, and the record says the keychain was kept. A test that needs the app signed out has to sign out itself.

Setup says when it reinstalls, and why, before deleting anything:

```text
slate: env first-launch: reinstalling com.example.app on { simulator = "iPhone 16" }: notifications wanted provisional: simctl privacy has no notifications service to reset it
```

The record keeps the reason in `fresh_install.reason`, and each permission the reinstall reached has `how` set to `reinstall`. `slate env up` prints it as `reinstalled: <reason>`.

## Builds and devices

- `device` picks the device. When it isn't connected (a simulator that isn't booted, an Android serial `adb` doesn't list, an iPhone that isn't paired), the run stops before anything plays and says so. Slate doesn't boot a simulator or start an emulator.
- Without `build`, the device must have the app already, or the run stops before anything plays.
- `build` is installed when the device doesn't have the app, or has a different build from the file's. A build is told by its SHA-256 (of the file as given, or every file in an `.app`): on Android, the installed APK's hash (`adb shell sha256sum`), against the `.apk` or the `.apk` in an archive; elsewhere, and for an `.aab` or `.apks`, the hash the [record](#the-record) kept when setup installed it, while the installed app's version and build number are still the record's. Installing over the app (`adb install -r`, `xcrun simctl install`, `xcrun devicectl device install app`) keeps its data and permissions; it isn't a reinstall. Which formats each device takes is in [Build formats](#build-formats); on the Mac `build` is the app to launch and nothing is installed.
- The record keeps the device's model (Android's `ro.product.model`, the simulator's or iPhone's name) and the build: its path and hash.
- `build` can be an https URL. Setup downloads it into the cache (see [A build from a URL](#a-build-from-a-url)) and installs the cached file. The record keeps the cached file's path.
- An install that would replace the app rather than update it (signed with another key, or an older version) loses the app's data, so it counts as a reinstall: with `reinstall = "never"`, setup stops before installing and says why. Slate checks the installed app's signature and version against the build before it installs; where it can't tell beforehand, it reads the permissions after installing and records a reinstall when they were reset.

### A build from a URL

An env's `build`, `[app] path` in `slate.toml`, and `slate build fetch <url>` all take an https URL. Plain http is refused unless the host is this machine (`localhost`, `127.0.0.1`, `[::1]`).

```toml
[env.release]
device = { android = "emulator-5554" }
app = "com.example.app"
build = "https://builds.example.com/app-release.apk#sha256=9f2c…"
```

- Downloads go in `$SLATE_HOME/builds/<key>/<file>` (`~/.slate/builds` by default). `<key>` comes from the URL. `<file>` is the last part of the URL's path, or `build` when the path has none. A sidecar, `.fetched.json`, sits beside the file. It holds the URL, the server's ETag, size and Last-Modified, and the file's SHA-256.
- A download is written to a `.part` file first. Slate checks it, then moves it into place, so the cache never holds half a build. The check uses the pinned SHA-256 when there is one: `--sha256 <hex>`, or `#sha256=<hex>` at the end of the URL. Otherwise it uses the MD5 the server gives: `Content-MD5`, `x-goog-hash`, or an ETag of 32 hex digits, as S3 and Google Cloud Storage send. The length must also match `Content-Length`. A build that fails the check is deleted, and slate stops with exit 4.
- A pinned copy whose SHA-256 still matches is used with no request at all. Without a pin, slate sends a HEAD and reuses the copy when the ETag and size are unchanged (or, when the server sends no ETag, the Last-Modified date and size). A server that sends none of these is downloaded from each time.
- If the server can't be reached (no connection, a timeout, or a 5xx answer), slate uses the cached copy when it still matches its sidecar's SHA-256. It warns on stderr: `slate: warning: couldn't reach <url> (…); using the cached copy <path>`. With no cached copy, slate stops with exit 3. A 4xx answer, such as a 404, is no network failure: slate stops with exit 4 and doesn't fall back to the cache.
- `slate build fetch <url> [--sha256 <hex>]` prints the cached file's path on stdout.
- Slate only downloads here. A downloaded `.zip`, `.tar.gz` or `.dmg` is then unpacked as any other archive is ([Build formats](#build-formats)).

### Build formats

`slate install`, an env's `build` and `[app] path` all take the same formats, through one path:

| Device | Takes | How it's installed |
| --- | --- | --- |
| Android | `.apk` | `adb install -r` |
| Android | `.aab` | `bundletool build-apks --connected-device` makes the device's APKs, then `bundletool install-apks` |
| Android | `.apks` | `bundletool install-apks` |
| Simulator | `.app`, `.ipa` | `xcrun simctl install`; an `.ipa`'s `Payload/*.app`. An app built for iPhone is converted first (below) |
| iPhone | `.app`, `.ipa` | `xcrun devicectl device install app` |
| Mac | `.app`, `.dmg` | Nothing is installed: slate launches `<app>/Contents/MacOS/<CFBundleExecutable>`. Nothing is copied into `/Applications` |
| any | `.zip`, `.tar.gz` (`.tgz`) | Unpacked, and the build in it is installed as above |

- An archive (`.zip`, `.tar.gz`, `.dmg`) is unpacked once into `$SLATE_HOME/builds/unpacked/<sha256>/` and reused while the archive's SHA-256 is the same. A `.dmg` is attached with `hdiutil attach -nobrowse -readonly -noautoopen`, its `.app` copied out, and detached. Slate looks for the build up to four folders down, skipping hidden folders and `__MACOSX`, and takes the one nearest the top; two builds at that depth are refused, naming both.
- What slate makes of a build (an `.ipa`'s app, a simulator's copy, a device's APKs) goes in `.slate/` inside that folder. The record and the hash are always the build's as given.
- `.aab` and `.apks` need [bundletool](https://developer.android.com/tools/bundletool): `brew install bundletool`, or `SLATE_BUNDLETOOL=<bundletool-all.jar>` to run a jar with `java -jar`. An `.aab` is signed with the keystore in `SLATE_KEYSTORE`, its key `SLATE_KEY_ALIAS`, and the passwords `SLATE_KEYSTORE_PASS` and `SLATE_KEY_PASS`; without `SLATE_KEYSTORE`, bundletool signs with `~/.android/debug.keystore`. The passwords are handed to bundletool in files, never on its command line.
- On a simulator, `xcrun vtool -show-build` says what the app is built for. An app built for the simulator installs as it is. An app built for iPhone (`platform IOS`), such as a release `.ipa`, is converted with the `ios-sim-release.sh` slate carries, written to `$SLATE_HOME/tools/<version>/`: the platform is rewritten and the app re-signed ad hoc, and in a Flutter app (one with `Frameworks/Flutter.framework`) the Metal workarounds are added. The conversion is kept and reused. A Flutter app is converted with the Flutter that built it (set `FLUTTER`). An app that isn't a Flutter app installs with a note that it has no slate server to connect to; a converted build the simulator won't install is refused, naming the build.
- `slate install <build> (--to <connection> | --device <serial|udid> | --mac)` installs over the app, keeping its data, and prints what it installed. `--device` takes an adb serial, a booted simulator's udid or name, or a connected iPhone's udid. `--mac` prints the executable to launch. `--sha256` pins the build. `slate install` doesn't make the env checks (same app, older build).

## Setup, in order

`slate drive --env <name>` does this before the first test:

1. Read the environment from `slate.toml` and `slate.local.toml`. Errors in it stop the run here.
2. Reach the device. Install `build` when it's [needed](#builds-and-devices).
3. Launch the app and read `GET /permissions` (and, on Android, `dumpsys package`; on the Mac, nothing is read: see [The Mac](#the-mac)). Any permission the app doesn't declare stops the run here, [naming the key](#which-key-the-app-declares), before anything is changed.
4. Work out, for each permission, what reaches its state: nothing, the OS's tool, the app's request or a reinstall.
5. Stop the app. When a [reinstall](#reinstalling) is needed and allowed, do the one reinstall first, launch the app and read the state again. Then make the OS tools' changes.
6. Launch the app. Have it ask for each permission that goes forward from `not-asked`, one at a time, and answer each prompt.
7. Read the state again (not on the Mac) and write [the record](#the-record).
8. Compare the environment with the record. Any difference stops the run before the first test.

A stop in setup exits 3 when Slate can't reach the device or the app, as for any launch, and 4 otherwise: the environment isn't one this device and app can have.

## The record

The record is what setup did: every permission's wanted state, the state it reached, how it got there, and, for one it didn't reach, why. Setup writes it to `$SLATE_HOME/environments/<device>/<app id>.json` (`~/.slate` when `SLATE_HOME` isn't set) and the run copies it to `<out>/environment.json` beside the [run report](../README.md#run-reports):

```json
{
  "env": "first-launch",
  "device": { "simulator": "10C58C88-F29D-4B4B-9160-338B32728665" },
  "model": "iPhone 16",
  "app": { "id": "com.example.app", "version": "1.2.0", "build": "15" },
  "build": { "path": "/p/build/ios/iphonesimulator/Runner.app", "sha256": "9f2c…" },
  "written": "2026-12-15T14:02:11Z",
  "fresh_install": {
    "installed": "2026-12-15T14:01:40Z",
    "reason": "notifications wanted provisional: simctl privacy has no notifications service to reset it",
    "used_by": null
  },
  "keychain": "kept",
  "permissions": {
    "camera": { "wanted": "not-asked", "state": "not-asked", "how": "reinstall" },
    "notifications": { "wanted": "provisional", "state": "provisional", "how": "reinstall, app request" },
    "photos": { "wanted": "limited", "state": "limited", "how": "reinstall, app request, tapped Limit Access…, closed the picker by relaunching the app" }
  },
  "not_applied": []
}
```

A permission setup couldn't reach goes in `not_applied` with its reason, and the run stops before the first test, naming each one:

```text
slate: env iphone: not applied, so no test ran:
  camera: wanted not-asked, is granted: a real iPhone has no tool to reset it, and reinstall is never
  photos: wanted granted, is denied: a real iPhone has no tool to reset it, and reinstall is never
```

- Before the first test, the run compares the environment with the record: the device, the app and its build, every permission's wanted state, and `not_applied`. It reads the state once more where it can (not on the Mac) and compares that too, since the app may have changed something while it started. Any difference stops the run (exit 4, as for a config that isn't right), and nothing plays.
- The record holds the environment it was written for. Setup on the next run reads it to know whether an unused fresh install is there, and moves nothing that already matches.
- `fresh_install` is the last [reinstall](#reinstalling): when, and why (each permission only a reinstall reached, or `fresh-install: setup hasn't made one` / `fresh-install: <test> used the last one`). `keychain` is `kept` after a reinstall on iOS.
- When a test that needs `fresh-install` has run, the run writes its name to `fresh_install.used_by`. A record whose fresh install is used up provides `fresh-install` no more.

## The Mac

On the Mac Slate only resets a permission to `not-asked`, with `tccutil reset <service> <bundle id>` and the service from the [table](#permissions). Every other state, and `not-asked` for `location` and `notifications` (which aren't `tccutil` services), is [not applied](#the-record): `the Mac reaches not-asked only, through tccutil`. A GPUI app's server has no `GET /permissions`, so on the Mac Slate doesn't check what the app declares, and the record says what `tccutil` did and isn't read back. An app that isn't a bundle with an id can't be reset, and is reported the same way. `tccutil` also refuses a bundle id macOS doesn't know (`No such bundle identifier`): the app has to be a bundle registered with LaunchServices, in `/Applications` or `~/Applications` rather than a temp folder, and a bare binary such as `target/debug/examples/hello` is reported the same way. `scripts/prove-env-mac.sh` wraps the GPUI hello example in such a bundle and proves the states above.

## What Slate never does

- Change the app's declared permissions: its `Info.plist`, its manifest or its entitlements. The developer adds a key; Slate names it.
- Reinstall when `reinstall` is `"never"`, or reinstall before every test.
- Turn on MDM or a configuration profile to set a permission.
- Boot a simulator, start an emulator or reset a whole device.
- Clear the app's data outside a reinstall, or reset the iOS keychain.
