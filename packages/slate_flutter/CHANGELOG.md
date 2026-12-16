## Unreleased

* `SlateServer.runApp` runs the app in the time and look slate launched it with: `clock.now()` fixed at `time`, the `zone`, and the appearance, text size and locale on the platform dispatcher the app sees. `SlateServer.look` gives them, and the accent for an app that takes it. `GET /info` gives a `look` of what the app takes and set. See docs/time-and-look.md.

* `GET /idle` and `POST /wait` with `idle` say when the app has settled: no frame waiting, no animation running, nothing marked with the new `SlateLoading` still loading. `GET /info` says `"idle": true`.
* Text cursors don't blink while the server serves, so a focused field doesn't keep the app busy.
* `POST /act` waits for the app to be idle, up to a second, instead of a fixed 50 ms.

## 0.1.0

* `SlateServer.start()` serves the app's semantics tree, node actions, waits and screenshots over loopback in debug builds, as docs/protocol.md describes.
