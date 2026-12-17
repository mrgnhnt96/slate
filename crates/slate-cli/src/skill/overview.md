# Slate, for agents

Slate drives and tests apps without a person at the screen. A GPUI app on the Mac runs hidden: no window shows, nothing takes the focus, and the Mac's pointer and keyboard are never used. A Flutter app with `slate_flutter`, on Android, an iOS simulator or an iPhone, is driven through its own server, as a GPUI app built to serve can be on the Mac. Tests are `.slate` files (or JSON steps files) that find controls by their accessibility tree, act on them and check what the screen shows.

## The loop

1. **Find the app.** `slate config` prints the project's settings (`slate.toml`) and where each came from, the app included. For an app on a phone, connect first: `slate connect --simulator <bundle id> --as sim` (`slate skill phones`).
2. **Look before you write.** `slate tree --to <name> --select 'button in #toolbar'` lists the nodes a selector picks; `slate shot --to <name> --out now.png` shows the screen. For a hidden Mac app, play a test with a `tree "here"` step and read `<out>/here.json`.
3. **Write the test** in a `.slate` file. Look each line up with `slate steps <words>` (`slate steps long press`): it has every line's syntax, an example and where it runs.
4. **Check it**: `slate check tests/*.slate`. Exit 2 names the file, line and column of each problem; `--json` lists them.
5. **Run it**: `slate drive --steps tests/*.slate --out run` (add `--to <name>` for a connected app).
6. **Read the result**: the exit code first, then `run/report.json`: each test's `status`, its `steps`, the `failed_step`, and the `problem` with `expected` and `actual`. Shots of failures are in `run/captures/`. `slate explain <code>` says what an exit or error code means.
7. **Fix and run what failed**: `slate drive … --out run --failed` plays only the tests the last run into `run` failed.

## Exit codes

| Code | Means | Do |
| --- | --- | --- |
| `0` | Everything passed. | Done. |
| `1` | A test failed: the app wasn't as a step said. | Read the failed step's `problem` in `report.json`; look at the shot. Fix the test or the app. |
| `2` | A file or the command line doesn't read. | Fix the line `slate check` names. Nothing played. |
| `3` | slate couldn't launch or reach the app, or a test had an error. | `slate health`; connect again; read the app's log. Not the test's fault. |
| `4` | The options, `slate.toml` or a saved connection are wrong. | `slate config`; `slate explain <key>`. |

## Rules that save a run

- **Find nodes by selector, not by point.** `#send` (an id), `button "Send"`, `row in #inbox first`. A point (`click at 120, 40`) breaks when the layout moves. A selector that matches two nodes fails, listing them: narrow it.
- **Wait for what you need, not for a time.** `wait for #results within 5s`, not `wait 2s`. Each step that acts already waits for the app to settle.
- **Check what the screen shows.** `expect` and `wait for` judge the app: their left side has to come from it (`text(#x)`, `count(…)`, a node). Check a script's value (a shell line, a file, an http reply) with `assume`, which isn't a UI check.
- **A failure is the app; an error is the setup.** Exit 1 means the app isn't as the test says. Exit 3 means slate didn't get to test: don't change the test for it.
- **Don't guess a name.** `slate steps`, `slate explain` and `slate help <command> --json` say what exists. Each is built from the code, so it matches this slate.
- **Keep secrets out of files.** Declare them in `slate.toml` as `[vars.<name>]` with `secret = true` and give the value with `--var` or an environment variable; slate prints them as `***`.

## Look things up

| Command | Gives |
| --- | --- |
| `slate steps [words] [--json]` | Every step and `.slate` line: syntax, example, where it runs. |
| `slate explain <name or words> [--json]` | What an exit code, error code, report status, `slate.toml` key, `[env.<name>]` key, permission, need or step means. |
| `slate help [command] [--json]` | Every command, its flags and its subcommands. |
| `slate capabilities [--json]` | What slate can do, grouped, a command each. |
| `slate skill <topic> [--json]` | A page of this guide. |

## Topics

`slate skill <topic>` prints one:
