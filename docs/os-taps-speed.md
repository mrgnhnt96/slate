# OS tap speed

How long slate's OS taps take on each kind of device, measured with `slate bench os-taps`, so a change to how slate touches a phone can show what it saved. Each device has one table; each run of the bench adds a row.

**Contents:** [Run the bench](#run-the-bench) · [What each number includes](#what-each-number-includes) · [Android emulator](#android-emulator) · [iOS simulator](#ios-simulator) · [Where a tap's time goes](#where-a-taps-time-goes) · [Compared with quill](#compared-with-quill)

## Run the bench

Benchmark an Android emulator or phone and an iOS simulator with the slate_flutter example app in front:

```sh
scripts/bench-os-taps.sh --android emulator-5554 --simulator 82CEBEAA-1C06-47C1-9E2E-481C3C268E94
```

It needs `cargo`, `flutter` and `adb`, and for a simulator idb (`brew install facebook/fb/idb-companion && pipx install fb-idb`). The script builds slate in release, builds the example with `flutter` (or `$FLUTTER`), installs it afresh on each device, launches it and runs the bench. With neither `--android` nor `--simulator` it benches both, on the first ready device `adb devices` lists and the only booted simulator. `--keep-app` launches the example already installed instead of building it. Anything after `--` goes to the bench, such as `-- --reps 50`.

Each device's results go to `target/slate-bench/os-taps/` (or `--out DIR`):

- `android.md`, `simulator.md`: the table of every measure, and the row to paste into this page.
- `android.json`, `simulator.json`: every time taken, in milliseconds.

To bench a device with whatever app is in front, run the command yourself:

```sh
slate bench os-taps --device emulator-5554 --json android.json
```

`--device` takes an Android serial as `adb devices` lists it, or a simulator's udid, name or `booted`. A serial `adb devices` lists as ready is benched as Android, and anything else as a simulator. `slate bench os-taps --help` lists the rest:

| Flag | Default | What it does |
| --- | --- | --- |
| `--reps N` | `30` | How many times each gesture is timed. |
| `--connects N` | `5` | How many fresh connections are timed. |
| `--at X,Y` | a quarter across the status bar | Where taps land and swipes start, in pixels on Android and points on iOS. |
| `--swipe-ms MS` | `100` | How long each swipe moves. |
| `--gap MS` | `150` | The pause between repetitions, so two taps aren't a double tap. It isn't counted. |
| `--skip LIST` | none | Leave out any of `tap`, `swipe`, `screen-read`, `screen-size`, `back`, `home`. |
| `--route TEXT` | the route slate takes | What to call the route in the results. |

Back and Home run last, because they take the app out of the front. The taps land in the status bar and the swipes move sideways along it, so they press nothing in the app. On iOS a tap on the status bar does scroll a list to its top, so the app shouldn't be scrolled down while it's benched.

## What each number includes

The bench times each call on the Mac with a monotonic clock, around the same calls a step `like a finger` makes (`crates/slate-cli/src/touch.rs`). A time is everything the call costs: starting the `adb`, `idb` or `xcrun` process it runs (or, on a simulator, the gRPC call to its companion), the round trip to the device and back, the device's own work, and the gesture's own length. The tables give the gesture's own length separately, under the measure that has one.

| Measure | What's timed | The gesture's own length |
| --- | --- | --- |
| Connect | A new connection until its first answer from the device: the screen's size, which every gesture needs before slate can send it. On a simulator this includes reaching its `idb_companion` (starting one when idb runs none for it) and finding its udid with `xcrun simctl list devices` when it isn't given by its udid, and on Android, since slate's injector, starting the injector. | none |
| First tap | The first tap on the connection timed first. | none: a tap presses and lifts at once |
| Tap | A tap, on a connection already in use. | none |
| Swipe | A swipe sideways. | 100 ms, `--swipe-ms` |
| Screen read | Reading the OS's screen, as `tap os` does: `uiautomator dump` on Android, the companion's accessibility read (what `idb ui describe-all` prints) on iOS. | none |
| Screen size | Reading the screen's size, which slate does before every tap, swipe, drag and scroll in a step. | none |
| Back | `KEYCODE_BACK` on Android. On iOS, a screen size read and then a swipe in from the left edge. | 0 on Android, 300 ms on iOS |
| Home | The Home button. | none |

The Connect column gives the first connection's time, then the p50 of all of them in brackets. The first can be slower than the rest, as on a simulator that has just booted. p50 and p95 are by nearest rank over the repetitions. All times are in milliseconds.

## Android emulator

`picto_lowend_api29`: Android 10 (API 29), arm64, 1080x1920 pixels, slim boot. adb 1.0.41 (platform-tools 37.0.1). The Mac is an Apple M2 Max with macOS 26.6.2.

| Date | Commit | Route | Connect first (p50) | First tap | Tap p50 / p95 | Swipe p50 / p95 | Screen read p50 / p95 | Screen size p50 / p95 | Back p50 / p95 | Home p50 / p95 |
|---|---|---|--:|--:|--:|--:|--:|--:|--:|--:|
| 2026-12-15 | d5dff52 | adb shell input, an adb process a touch | 21 (29) | 190 | 95 / 129 | 213 / 263 | 1132 / 1218 | 39 / 63 | 91 / 145 | 100 / 141 |
| 2026-12-15 | d5dff52 | adb shell input, an adb process a touch | 19 (20) | 90 | 94 / 101 | 211 / 256 | 1145 / 1177 | 20 / 21 | 96 / 138 | 106 / 137 |
| 2026-12-15 | f6cf5b6 | slate's injector, one app_process for the run | 128 (113) | 25 | 5.2 / 15 | 124 / 132 | 1160 / 1212 | 1.2 / 4.5 | 5.7 / 13 | 1.5 / 4.9 |
| 2026-12-15 | f6cf5b6 | slate's injector, one app_process for the run | 115 (131) | 16 | 4.1 / 9.8 | 126 / 131 | 1132 / 1198 | 2.0 / 4.9 | 4.8 / 8.8 | 3.7 / 9.6 |

The first two rows are the baseline: the first right after the example was installed afresh, the second with it already installed. The p50s of tap, swipe, screen read, Back and Home agree within 7%; the first row's tap p95 was 129 against 101. The first tap and the screen size read were slower in the first row, which ran straight after the install.

The last two rows are after slate's injector, the same way: the first after a fresh install, the second with `--keep-app`. A connection now starts one process on the device (`app_process` running a small dex slate carries) and sends every touch, key and screen size read to it over `adb forward`, so a touch is one round trip on a socket that's already open:

- A tap went from about 95 ms to 4 or 5 ms, and Back and Home from about 100 ms to under 6.
- A swipe went from about 212 ms to 125, of which 100 ms is the swipe itself.
- Reading the screen's size went from 20 to 40 ms to 1 or 2.
- Connecting went from about 20 ms to 115 to 130: the first answer now waits for the injector to start, which is checking that its dex is on the device (pushing it the first time), starting `app_process` and the forward. A run pays that once; at the baseline's tap time it pays for itself by the second touch.
- The screen read didn't change: it is still `uiautomator dump`, not the injector.

## iOS simulator

iPhone 17, iOS 26.5, 402x874 points, slim boot. Xcode 27.3, idb_companion built 1 Nov 2026. Same Mac.

| Date | Commit | Route | Connect first (p50) | First tap | Tap p50 / p95 | Swipe p50 / p95 | Screen read p50 / p95 | Screen size p50 / p95 | Back p50 / p95 | Home p50 / p95 |
|---|---|---|--:|--:|--:|--:|--:|--:|--:|--:|
| 2026-12-15 | d5dff52 | idb ui, an idb process a touch | 779 (260) | 748 | 225 / 238 | 369 / 405 | 157 / 170 | 130 / 140 | 732 / 769 | 218 / 240 |
| 2026-12-15 | d5dff52 | idb ui, an idb process a touch | 254 (251) | 214 | 223 / 246 | 383 / 427 | 160 / 177 | 129 / 152 | 780 / 813 | 226 / 252 |
| 2026-12-15 | 5144f09 | idb_companion over gRPC, one connection a run | 155 (155) | 321 | 92 / 107 | 215 / 226 | 28 / 57 | 3.7 / 8.4 | 463 / 484 | 86 / 88 |
| 2026-12-15 | 5144f09 | idb_companion over gRPC, one connection a run | 142 (154) | 322 | 98 / 110 | 220 / 230 | 35 / 61 | 6.2 / 10 | 463 / 487 | 84 / 87 |
| 2026-12-15 | 5144f09 | idb_companion over gRPC, idb's own companion | 5.0 (5.9) | 318 | 97 / 107 | 218 / 228 | 33 / 65 | 5.0 / 10 | 462 / 489 | 86 / 88 |
| 2026-12-15 | 5144f09 | idb ui, an idb process a touch (`SLATE_IDB=cli`) | 249 (249) | 215 | 220 / 247 | 355 / 426 | 159 / 171 | 130 / 139 | 734 / 779 | 217 / 243 |

The first two rows are the baseline. The first was idb's first use since the simulator booted, and its first connection and first tap each took about half a second more than the second row's. The other measures agree within 10%.

The other four are after slate talks to the companion itself, over gRPC on its socket, with one connection kept for the run (`crates/slate-cli/src/touch/simulator.rs`). They were run one after another with `--keep-app`:

- **Rows 3 and 4:** idb ran no companion for the simulator, so slate started its own at each connection and stopped it when the connection ended. Starting it and waiting for its socket is most of the 150 ms Connect. The device was given by its udid, so `simctl` wasn't asked.
- **Row 5:** idb's own companion was running (`idb describe` had started it), and slate used it. Connect is then one call on an open socket.
- **Row 6:** `SLATE_IDB=cli` asked for the idb command, which is still the way in when the companion can't be reached. It matches the baseline.

Over the companion, the screen's size takes 4 to 6 ms instead of 130 ms, and the OS's screen takes about 30 ms instead of 160 ms. A tap takes about 95 ms and Home about 85 ms. Nearly all of that is the companion's own HID work, because the screen-size round trip shows the gRPC call itself costs about 5 ms. Back is a screen-size read plus a 300 ms swipe. The first tap on a connection takes about 320 ms, whoever started the companion.

## Where a tap's time goes

These were timed by hand at the baseline, 15 runs each, p50, on the same devices, to show what a faster route has to remove:

| Command | p50 |
| --- | --: |
| `adb -s emulator-5554 shell true` | 17 ms |
| `adb -s emulator-5554 shell input tap 270 38` | 89 ms |
| `adb -s emulator-5554 shell "input tap …; input tap …"` | 154 ms |
| `idb --help` | 127 ms |
| `idb ui tap --udid … 100 17` | 221 ms |
| `xcrun simctl list devices -j` | 141 ms |

- **Android:** adb itself costs about 17 ms a call. The rest of a 90 ms tap is `input`, which starts a Java process on the device for each command: a second tap in the same shell adds about 65 ms. slate's injector, which stays running on the device and injects every touch, removed both: a tap is now about 5 ms, the rest of the round trip through `adb forward`.
- **Simulator:** starting idb's Python command line costs about 127 ms before it does anything, and reaching the companion and tapping costs the other 95 ms. Each new connection also asks `simctl` for the udid, which takes 141 ms. slate's one gRPC connection to the companion for the run removed the start-up, and `simctl` is asked only for a name or `booted`: a tap is now about 95 ms, almost all of it the companion's, and the screen's size about 5 ms.
- **Every tap, swipe, drag and scroll in a step** reads the screen's size first: about 130 ms on the simulator with `idb describe` (about 5 ms over the companion), on top of the tap itself. On Android it was 20 to 40 ms with `dumpsys`; the injector answers in 1 or 2 ms.

## Compared with quill

quill's own notes time almost none of its touches. What they give, beside this page's p50:

| Measure | quill | slate baseline |
| --- | --- | --- |
| Simulator screen read | about 1 s | 157 ms |
| Android screen read | about 2 to 3 s, with a reader that waits up to 2 s for the screen to go idle | 1132 ms, `uiautomator dump` |
| Real iPhone screen read | about 3 to 9 s | not measured yet |
| Real iPhone tap (iOS 27+) | a 50 ms contact plus one round trip to a worker that stays running, not timed | not measured yet |
