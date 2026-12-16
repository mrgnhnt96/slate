## Unreleased

* `GET /idle` and `POST /wait` with `idle` say when the app has settled: no frame waiting, no animation running, nothing marked with the new `SlateLoading` still loading. `GET /info` says `"idle": true`.
* Text cursors don't blink while the server serves, so a focused field doesn't keep the app busy.
* `POST /act` waits for the app to be idle, up to a second, instead of a fixed 50 ms.

## 0.1.0

* `SlateServer.start()` serves the app's semantics tree, node actions, waits and screenshots over loopback in debug builds, as docs/protocol.md describes.
