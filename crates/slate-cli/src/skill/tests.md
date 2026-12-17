# Writing tests

A `.slate` file holds tests, several to a file. `slate drive --steps` and `slate check` take it, and a JSON steps file (a list of steps, one test a file) wherever they take one. `slate steps` lists every line and step.

```text
app {
  run "target/release/my-app" "--sample"   // the program, then its arguments
  size 800x500
}

test "sending a message" @smoke {
  wait for label "Inbox" within 3s
  type "Hi" into #message
  tap #send
  expect text(#status) == "Sent"
  expect count(row in #sent) >= 1
  shot "after-send"
}
```

- `test "name" @tag { … }`: one test, a step a line. Names are unique in a file. `--tags smoke` runs the tests tagged `@smoke`; `--exclude-tags slow` leaves some out; `-t sends` picks by name.
- The `app` block says which app the file drives, as `slate.toml`'s `[app]` does, and wins over it. Flags win over both. Leave it out when `slate.toml` has the app, or when the run uses `--to`.
- A duration has its unit: `300ms`, `3s`. Comments start with `//`.

## Finding a node

A node in a line is a selector, written straight in:

| Selector | Picks |
| --- | --- |
| `#send` | The node with that accessibility id. |
| `button "Send"`, `"Send"` | A button labelled exactly Send; any node labelled Send. |
| `row ~"lunch"`, `row ^"Re:"`, `row /^Invoice \d+$/i` | Label contains (any case), starts with, matches. |
| `row in #inbox`, `#list > row` | Inside `#inbox`; directly inside `#list`. |
| `row:has(#unread-dot)`, `button:not([enabled])` | With a node inside it; not matching. |
| `[value="3"]`, `[enabled]`, `[!focused]` | A property or a state. |
| `row in #inbox first`, `nth 2`, `last` | One of several, counting from 1. |

A selector that matches no node fails the step (after its wait); one that matches several fails listing them, so a step never acts on a node by chance. A hidden node is skipped. A node scrolled out of view is found but can't be tapped: `scroll until #row-20` first. `slate pick -- <app>` (Mac) or `slate pick --to <name>` (phone) shows the selector for the control you point at.

## Acting and checking

The lines an agent reaches for most (`slate steps <name>` has the rest):

| Line | Does |
| --- | --- |
| `tap #send` | The node's own press action. |
| `click #send`, `double click #pad`, `right click #row` | A click on a place. |
| `type "hi" into #message`, `press cmd-k`, `set #volume to 40`, `clear #field` | Text, keys and values. |
| `scroll #rows down 2`, `scroll until #row-20 within 5s`, `drag #chip to #bin` | Scrolling and dragging. |
| `choose menuitem "Pear" from #fruit`, `menu "View > Hide Sidebar"` | Popups and the menu bar. |
| `wait for <check> within 5s`, `wait for idle` | Wait until a check holds, or the app is idle. |
| `expect <check>` | Check once, now. |
| `shot "name"`, `tree "name"`, `compare "home"` | Save the window, its tree, or compare it with a baseline. |

A check is a node and what holds of it: `#send`, `#send is enabled` (or `focused`, `selected`, `checked`, `visible`, `hidden`, `empty`, each after `is not` too), `text(#x) == "Hi"`, `text(#x) contains "by"`, `count(row in #inbox) == 3`, `number(#volume) > 30`, `#badge shows "3"` (read from the pixels). A state change has to show: after the step that changed it, the node's area must look different too.

## Values, functions and files

- `let n = number(#unread-badge)` names a value for the rest of the test; `${n}` puts it in text. Values can come from the app, `shell json "…"`, `file json "…"`, `http get "…"`, `env("NAME")`.
- `assume r.status == 200` checks a script's value; `expect` is for what the app shows.
- `test "signs in as ${u.name}" for u in file json "users.json" { … }` makes a test for each row.
- `fn write_to(who, subject = "Hi") { … }` holds lines a test calls: `write_to("ann@example.com")`.
- `screen inbox = #inbox { compose = button "Compose" }` and `alias send = button "Send"` name selectors: `tap inbox.compose`.
- `import "helpers.slate"` takes another file's functions, screens and aliases. `global.slate` beside `slate.toml` is imported by every file.
- `before all`, `before each`, `after each`, `after all` play lines around a file's tests.
- `if text(#banner) contains "Sale" { … } else { … }` branches on what the app shows.
- `${name}` is a run variable from `slate.toml`'s `[vars.<name>]`.

## Before you run

`slate check tests/*.slate` reads every file without launching anything and names each problem's line and column. `slate check --json` gives them as a list. The language server (`slate-lsp`) gives the same problems, hover and completion in an editor.
