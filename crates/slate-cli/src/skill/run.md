# Running tests and reading the report

```sh
slate drive --steps tests/*.slate --out run                 # slate.toml's app, launched hidden
slate drive --steps tests/*.slate --out run --to phone      # a connected app (slate skill phones)
slate drive --steps tests/*.slate --out run -- target/debug/my-app --its --args
```

- `--out` is the run folder, made when missing. Each run there replaces the last.
- `--tags smoke`, `--exclude-tags slow`, `-t "sends"` pick tests. A run that leaves none exits 2.
- `--var name=value` gives a variable its value. `--parallel 4` spreads the tests over 4 hidden instances.
- `--format` picks what goes to stdout: `text` (the default), `verbose` (each step), `json` (the whole run at the end), `ndjson` (an event a line: `run`, `test`, `step`, `test_end`, `run_end`) or `junit`.
- `--shots failure|every|never` and `--record` capture the app through its server; they land in `<out>/captures/`.

## What a run leaves

| File | Holds |
| --- | --- |
| `report.json` | The run: `summary` (`tests`, `passed`, `failed`, `errors`, `skipped`), and `tests`, each with `name`, `file`, `status`, `duration_ms`, `steps`, `failed_step`, `problem` and `saved` files. |
| `report.html` | The same on one page, with shots inline. For a person. |
| `junit.xml` | For CI: a failure is `<failure>`, an error `<error>`. |
| `captures/` | Shots and recordings slate took by itself. |
| `<name>.png`, `<name>.json` | What the tests' `shot`, `tree` and `menus` steps saved (in a folder a test when there's more than one). |

A step's `problem` has `kind` (`failure` or `error`), `message`, and `expected` and `actual` when the step said them. `status` is `passed`, `failed`, `error` or `skipped` (`slate explain skipped`).

## When a test fails

1. Read the failed step and its `problem.message`. It names what it looked for and what it saw: `no node is "send"`, the nodes an ambiguous selector matched, the last value a wait saw.
2. Look at `captures/<test>-failure.png`, and the tree if the test saved one.
3. Exit 3 or a step with `kind: "error"` isn't the test's fault: the app didn't launch, stopped answering or its server doesn't do the step. Run `slate health`, connect again, and read the app's log.
4. Change the test, or the app, and play only what failed: `slate drive … --out run --failed`.

## Faster loops

- `--watch` runs again each time a test file, an import, `global.slate` or `slate.toml` is saved. The app stays up between runs.
- `--failed` plays only the tests the last run into the same `--out` failed.
- `--break-at tests/inbox.slate:12` pauses before that line; write `resume`, `step` or `stop` on stdin. Stdout is `ndjson` with a `paused` event.
- `--seed N` plays a run's random picks again; every run says its seed.

## Screenshot baselines

`compare "home"` (or `compare "card" of #card tolerance 8 allow 0.5% mask #clock`) checks the window against `baselines/<framework>-<platform>/home.png` beside the test file. A missing or different baseline fails the step and leaves `<name>.png`, `<name>-baseline.png` and `<name>-diff.png` in the run folder. `--update-baselines` writes the new pictures: only run it when the new look is right.
