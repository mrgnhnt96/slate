# Checking an app: ids, accessibility, baselines

```sh
slate doctor ids --to app                           # duplicate ids, and controls with no id
slate doctor ids --to app --steps tests/*.slate     # on every screen the tests reach
slate doctor accessibility --to app --json          # or a11y: labels, Tab order, contrast, target size
```

- Both read the screen a connected app shows, or play tests (`--steps`) and check each screen as it comes. They exit 1 when they find anything.
- `--skip <file>` leaves out what each selector in the file picks (one a line); a line can name the one check it skips: `contrast: Label "Optional"`.
- `--json` prints the findings: `doctor ids` gives `screens`, `unread`, `duplicates`, `missing`, `skipped`.
- In a test, `check accessibility` fails the test on what the accessibility checks find on that screen.

A control with no id makes every test that touches it fragile. Fix ids in the app (a GPUI element needs both `.id(…)` and `.role(…)` to be in the tree) rather than reaching for points.

## Writing tests by using the app

- `slate pick -- <app>` (Mac) or `slate pick --to <name>` (phone) shows the selector for the control under the pointer or finger and copies it.
- `slate record new.slate -- <app>` (or `slate record new.slate --to <name>`) writes `.slate` lines as you use the app. Replay the file with `slate drive`.

Both need a person at the screen: an agent reads the tree (`slate tree --to <name> --select …`) instead.

## Baselines

`compare "home"` checks the window against a saved picture (`slate skill run`, Screenshot baselines). Fix the time and look in `slate.toml` first (`slate skill project`), or the clock and the theme will differ from run to run.
