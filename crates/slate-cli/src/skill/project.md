# A project: slate.toml, instances and variables

`slate.toml` holds what a run needs, so the command line doesn't have to. slate reads `--config`, or the nearest `slate.toml` in the current folder or above. `slate config` prints every setting and where it came from; `slate explain <key>` says what one means (`slate explain app.reuse`, `slate explain --parallel`).

```toml
[app]
path = "target/debug/my-app"   # or an https URL, fetched and cached
args = ["--data", "${data}"]
size = "1280x820"
reuse = true                   # keep instances running and reuse them

[timeouts]                     # milliseconds
launch = 30000
wait = 1000

[seed]
dir = "fixtures/data"          # copied into each instance's data folder before it launches

[run]
shots = "failure"
parallel = 2

[vars.password]
description = "The test account's password"
secret = true
env = "TEST_PASSWORD"
```

- Each setting comes from the first of: the flag, a `.slate` file's `app` block, the project's `slate.toml`, a `slate.toml` beside the test file.
- An unknown key is an error (exit 4): `slate explain <words>` lists the real ones.
- A variable's value comes from `--var name=value`, then `slate.local.toml`'s `[vars]` (one person's values, kept out of git), then its environment variable (`SLATE_VAR_<NAME>`, or the one `env` names), then `default`. A secret prints as `***`.
- `${data}`, `${port}` and `${slot}` are each instance's data folder, port and slot.

## Instances

`slate drive` without `--to` or an app after `--` runs `slate.toml`'s app as hidden instances and drives each through its server.

```sh
slate up --count 4    # launch (or reuse) 4 instances and keep them
slate health          # does each answer? exit 3 when one doesn't
slate cleanup         # quit the ones no run is using; --data removes their data folders too
```

- With `reuse = true` a run reuses an instance that still answers and was launched the same way (app, arguments, environment, size, look, seed). One launched another way is left running and named (`size was 800x600, now 1024x768`), and a fresh one launched. `--fresh` always launches new ones.
- `--parallel N` (at most 10) shares the tests out from one queue, a test to an instance at a time, as one run with one report.
- A seed can be a golden instance: set its data up by hand in a `slate up` instance, quit it with `slate cleanup`, and put its id in `[seed] instance`.

## The time and look

`time`, `zone`, `appearance`, `accent`, `text_size` and `locale` in `[app]`, an `app` block or a flag (`--time 2026-03-14T09:26`, `--appearance dark`, `--locale de-DE`) fix the app's clock and look, so screenshots match from run to run. The app has to read them: a GPUI app through the `slate` crate, a Flutter app through `SlateServer.runApp`.
