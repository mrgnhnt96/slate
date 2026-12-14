# Slate for VS Code

Write, run and debug `.slate` tests in VS Code. The extension gives you:

- **Highlighting** for `.slate` files.
- **The language server** (`slate-lsp`), which gives you:
  - parse errors as you type
  - completion for steps, selectors, functions and screens
  - hover that shows how many nodes a selector matches in the running app
  - go to definition
  - an outline
- **The Test Explorer.** Each `test` block is a test there. Run uses `slate drive`. A failed step is marked on its line, and a failed `expect` shows a diff.
- **Breakpoints.** Set them on step lines and debug a file or a test. The run pauses before that line, using `slate drive --break-at`. Step plays one line. The Variables view shows what the paused step's screens, fields, aliases and functions stand for.
- **The App tree.** It shows the connected app's tree, read again every few seconds while the view is open. Pick a node and the Inspector shows:
  - its ancestors
  - its state, frame and properties
  - a ranked list of selectors to copy (the best one first)

## Install

The extension calls two commands: `slate` and `slate-lsp`. From the repo root:

```sh
cargo install --path crates/slate-cli
cargo install --path crates/slate-lsp
```

Then build and install the extension:

```sh
cd editors/vscode
npm install
npx @vscode/vsce package
code --install-extension slate-0.1.0.vsix
```

To work on the extension itself, open `editors/vscode` in VS Code and press F5. That starts an Extension Development Host with the extension loaded.

## Connect an app

Hover counts and the App tree read the app behind a connection. By default that's the connection named `app`, which `slate connect` saves:

```sh
slate connect --mac -- target/release/my-app     # or --android, --simulator, --ios …
```

Tests run against what the file's `app` block or `slate.toml` says. You can also set `slate.drive.to` to run them against a connection. Breakpoints need an app with a server: `--to`, slate.toml's app, or an app that serves after `--`, such as a Flutter app with the slate package or a GPUI app.

## Settings

| Setting | Default | What it does |
| --- | --- | --- |
| `slate.path` | `slate` | The slate command. |
| `slate.server.path` | `slate-lsp` | The language server. Changing it restarts the server. |
| `slate.connection` | `app` | The connection that hover counts and the App tree read. |
| `slate.drive.to` | (empty) | The connection that tests run and debug against (`slate drive --to`). |
| `slate.tree.refreshMs` | `2000` | How often the App tree reads the app while it shows. `0` means only on Refresh. |

## Debugging

To debug a file, open it and press F5. You can also debug a test from the Test Explorer. A `launch.json` entry looks like this:

```json
{
  "type": "slate",
  "request": "launch",
  "name": "Debug Slate tests",
  "program": "${file}",
  "test": "sends mail"
}
```

- `test` runs only the tests whose name has it in it, like `slate drive -t`.
- `to` and `args` pass `--to` and more arguments to `slate drive`.

Breakpoints are fixed when a run starts. One you add during a run takes effect on the next run. Pause isn't supported: a run stops only at breakpoints and steps.

## Developing

```sh
npm test        # compiles, then runs the tests in test/ with node:test
```

The tests cover:

- test discovery
- reading `slate drive`'s ndjson
- the inspector's HTML
- the grammar
- the debug adapter, against a fake `slate`

They don't start VS Code.
