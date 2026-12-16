# OS tap speed

How long slate's OS taps take on each kind of device, measured with `slate bench os-taps`, so a change to how slate touches a phone can show what it saved. Each device has one table; each run of the bench adds a row.

**Contents:** [Run the bench](#run-the-bench) · [What each number includes](#what-each-number-includes) · [Android emulator](#android-emulator) · [iOS simulator](#ios-simulator) · [Real iPhone](#real-iphone) · [Where a tap's time goes](#where-a-taps-time-goes) · [Compared with quill](#compared-with-quill)

## Run the bench

Benchmark an Android emulator or phone and an iOS simulator with the slate_flutter example app in front, and a real iPhone with whatever app is in front:

```sh
scripts/bench-os-taps.sh --android emulator-5554 --simulator 82CEBEAA-1C06-47C1-9E2E-481C3C268E94
scripts/bench-os-taps.sh --iphone 00008140-0004510C2E88801C
```

It needs `cargo`, `flutter` and `adb`, and for a simulator idb (`brew install facebook/fb/idb-companion && pipx install fb-idb`). The script builds slate in release, builds the example with `flutter` (or `$FLUTTER`), installs it afresh on each device, launches it and runs the bench. With none of `--android`, `--simulator` and `--iphone` it benches the first two, on the first ready device `adb devices` lists and the only booted simulator. A real iPhone needs iOS 17 or later (before iOS 27 slate builds WebDriverAgent for it once, see the README), `uv` (`brew install uv`) and its udid as `xcrun devicectl list devices` gives it; nothing is installed on it. The script runs `slate procs --clean` first, which stops every process slate has running, so the iPhone's first connection is cold. `--keep-app` launches the example already installed instead of building it. Anything after `--` goes to the bench, such as `-- --reps 50`.

Each device's results go to `target/slate-bench/os-taps/` (or `--out DIR`):

- `android.md`, `simulator.md`, `iphone.md`: the table of every measure, and the row to paste into this page.
- `android.json`, `simulator.json`, `iphone.json`: every time taken, in milliseconds.

To bench a device with whatever app is in front, run the command yourself:

```sh
slate bench os-taps --device emulator-5554 --json android.json
```

`--device` takes an Android serial as `adb devices` lists it, a real iPhone's udid, or a simulator's udid, name or `booted`. A udid in a phone's own form (8 and 16 hex digits, or 40) is benched as a real iPhone, a serial `adb devices` lists as ready as Android, and anything else as a simulator. `slate bench os-taps --help` lists the rest:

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
| Connect | A new connection until its first answer from the device: the screen's size, which every gesture needs before slate can send it. On a simulator this includes reaching its `idb_companion` (starting one when idb runs none for it) and finding its udid with `xcrun simctl list devices` when it isn't given by its udid, and on Android, since slate's injector, starting the injector. On a real iPhone, since its worker is kept warm, the first connection is cold (it starts the worker) when no worker is running, and the rest are warm (they reach the running one). | none |
| First tap | The first tap on the connection timed first. | none: a tap presses and lifts at once |
| Tap | A tap, on a connection already in use. | none |
| Swipe | A swipe sideways. | 100 ms, `--swipe-ms` |
| Screen read | Reading the OS's screen, as `tap os` does: `uiautomator dump` on Android, the companion's accessibility read (what `idb ui describe-all` prints) on a simulator, and on a real iPhone a walk of the frontmost app's accessibility tree through the accessibility daemon (`remoteAXService`), a request an element, sent a level of the tree at a time. | none |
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

## Real iPhone

iPhone 16 Pro, iOS 27.3, 402x874 points, on USB with Auto-Lock off. pymobiledevice3 11.41.2 on Python 3.13.15. Same Mac.

| Date | Commit | Route | Connect first (p50) | First tap | Tap p50 / p95 | Swipe p50 / p95 | Screen read p50 / p95 | Screen size p50 / p95 | Back p50 / p95 | Home p50 / p95 |
|---|---|---|--:|--:|--:|--:|--:|--:|--:|--:|
| 2026-12-15 | 0498247+ | CoreDevice HID through uv, a worker for the run | 2811 (2399) | 122 | 128 / 135 | 180 / 191 | – | 76 / 84 | 460 / 483 | 496 / 505 |
| 2026-12-15 | e42d480 | CoreDevice HID, a worker kept warm between runs | 1698 (12) | 61 | 62 / 89 | 113 / 118 | – | 9.3 / 12 | 335 / 340 | 52 / 52 |
| 2026-12-15 | e42d480 | CoreDevice HID, a worker kept warm between runs | 5.5 (13) | 56 | 59 / 65 | 116 / 120 | – | 7.8 / 13 | 333 / 354 | 51 / 52 |
| 2026-12-15 | 7a5ceb0+ | CoreDevice HID, a worker kept warm; screen read a request at a time | 2837 (45) | 186 | 143 / 316 | 234 / 345 | 519 / 934 | 31 / 46 | 441 / 490 | 52 / 53 |
| 2026-12-15 | 7a5ceb0+ | CoreDevice HID, a worker kept warm; screen read a level at a time | 4766 (52) | 213 | 124 / 255 | 184 / 349 | 311 / 545 | 34 / 51 | 426 / 478 | 52 / 53 |
| 2026-12-15 | bf1ca83 | CoreDevice HID, a worker kept warm; the lock checked before each touch | 1396 (13) | 75 | 71 / 76 | 122 / 128 | 148 / 360 | 8.5 / 13 | 340 / 351 | 52 / 53 |
| 2026-12-15 | bf1ca83 | CoreDevice HID, a worker kept warm; the lock checked before each touch | 7.0 (11) | 63 | 70 / 74 | 124 / 130 | 131 / 300 | 10 / 13 | 341 / 351 | 52 / 52 |
| 2026-12-15 | f8e062e | CoreDevice HID, a worker kept warm; the lock checked with the turn | 1383 (16) | 73 | 62 / 65 | 114 / 121 | 155 / 399 | 9.5 / 12 | 337 / 347 | 52 / 52 |
| 2026-12-15 | f8e062e | CoreDevice HID, a worker kept warm; the lock checked with the turn | 12 (9.8) | 58 | 64 / 74 | 119 / 125 | 139 / 325 | 11 / 13 | 334 / 348 | 51 / 52 |

The first row is the baseline: the route as it was, timed with the bench's iPhone support on top (hence the `+`). Every connection started `uv run` with pymobiledevice3, which built its environment, started Python, opened a tunnel and a touch session, after `devicectl` had read the phone's iOS version and checked the developer disk image.

The next two rows are after the worker is kept warm. The first is cold, run by the script straight after `slate procs --clean`; the second ran right after it, and found the worker running. Now:

- **The environment is installed once.** slate installs the pinned pymobiledevice3 with `uv` into `~/.slate/iphone` the first time, which makes that connection 8.7 s with Python's download, or 5.9 s when uv already has Python and the packages and runs the worker from it, so a cold start no longer pays uv's 220 ms of set-up.
- **The worker checks the phone itself.** It reads the iOS version from the tunnel's handshake and asks the phone whether the developer disk image is mounted, which takes 50 ms. `devicectl`, which took 270 ms to 1.1 s, runs only when the image isn't mounted, as after the phone restarts.
- **Cold connect** went from 2.4 to 2.8 s to 1.7 s: starting Python and importing pymobiledevice3 (about 350 ms), the tunnel (about 220 ms) and the touch session (about 800 ms).
- **Warm connect** is 5 to 16 ms: the next run, or the next connection in the same run, reaches the running worker through its Unix socket. The worker stays up between runs, listed by `slate procs` as kept warm, and stops after 10 minutes with no slate connected, when the phone stops answering (it asks every 15 s when nothing else does), on `slate procs --clean`, or when a request fails, so the next touch starts it afresh.
- **Tap** went from 128 to about 60 ms, of which 50 ms is the finger held down. Every tap asks how SpringBoard is turned first; the worker now keeps one SpringBoard connection open, so that costs about 10 ms, not 80. Screen size, which is that question alone, went from 76 to 8 or 9 ms.
- **Swipe** went from 180 to about 115 ms, of which 100 is the swipe itself, and **Back** from 460 to about 335, of which 300 is its edge swipe.
- **Home** went from 496 to 52 ms, of which 50 is the press: the worker keeps the button service open, where it opened it, and waited 100 ms before closing it, for each press. The first press of a worker still opens it: 407 ms.

The last two rows time the screen read, both on Settings' first page (13 elements with a label), each cold, after `slate procs --clean`. The worker walks the tree of the app in front through `remoteAXService`, a request an element, and opens that session at its first read and closes it after 30 s without one. Its answers don't say which element they're for, but come back in the order asked:

- **A request at a time** (the baseline): each element's attributes waited for before the next was asked for. A read took 519 ms at p50, 934 at p95.
- **A level at a time**: every request for a level of the tree is sent, up to 64, before the first answer is waited for, and the answers are matched to the requests by their order; the elements are then put in reading order as before. A read went to 311 ms at p50, 545 at p95, with the same elements in the same order. Walked straight on the session, without the socket, the same page took 155 to 181 ms, against 562 to 935 a request at a time.
- **The first read** opens the session: 1740 ms before, 1113 after.

The other columns of those two rows are slower than the two before them: tap about 130 ms, not 60, and screen size about 33, not 9. That didn't come back on main (bf1ca83), benched on the same phone later the same day: the next two rows, cold and then warm, have taps at 70 ms and screen size at 9 or 10. Since T4356 each tap, drag and key checks that the screen is on and unlocked before it touches, and timed inside the worker, 15 times each, that check is two reads of SpringBoard's state through the notification proxy, about 6 ms each. A warm tap was then three steps, one after the other:

- **How SpringBoard is turned:** about 9 ms, which slate asks before each tap and drag, to turn the point into the touchscreen's place.
- **The lock check:** about 13 ms, the two states read one after the other.
- **The tap:** 51 ms, of which 50 is the finger held down.

The last two rows are after two changes:

- **Both states in one round trip:** the worker sends both requests before it waits for either answer, and matches each answer to its state by name, so the check takes about 8 ms. On its own this didn't show in the bench: 100 taps each, alternating with main, came out within 2 ms of main.
- **The lock checked with the turn:** slate's request for how SpringBoard is turned now says a touch follows, and the worker checks the lock at the same time, on its own connection, and the touch that comes within 250 ms goes by that check rather than asking again. Screen size, which asks for the turn alone, doesn't check. Alternating with main, 100 taps and swipes each and twice over, tap went from 70 ms to 63 or 64 at p50 (77 or 78 to 68 or 70 at p95), swipe from between 123 and 126 ms to between 115 and 118, and screen size stayed at 10 or 11.

A locked phone, or one whose screen is off, is still refused, by the same check. Their screen reads are of whatever app was in front, so they can't be set against the two rows above.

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
- **Real iPhone:** a warm tap is one round trip on the worker's socket for how SpringBoard is turned, with the lock checked at the same time (about 10 ms), then the 50 ms press. Connecting cold is mostly the phone's touch session (about 800 ms), which a worker kept warm opens once.
- **Every tap, swipe, drag and scroll in a step** reads the screen's size first: about 130 ms on the simulator with `idb describe` (about 5 ms over the companion), on top of the tap itself. On Android it was 20 to 40 ms with `dumpsys`; the injector answers in 1 or 2 ms.

## Compared with quill

quill's own notes time almost none of its touches. What they give, beside this page's p50:

| Measure | quill | slate baseline |
| --- | --- | --- |
| Simulator screen read | about 1 s | 157 ms |
| Android screen read | about 2 to 3 s, with a reader that waits up to 2 s for the screen to go idle | 1132 ms, `uiautomator dump` |
| Real iPhone screen read | about 3 to 9 s | 519 ms a request at a time; 311 a level at a time |
| Real iPhone tap (iOS 27+) | a 50 ms contact plus one round trip to a worker that stays running, not timed | 128 ms; about 60 since the worker is kept warm |
