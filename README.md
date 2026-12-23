# Slate

Run a GPUI app hidden and take screenshots of it or drive it with keys and clicks, without the window showing up or taking focus.

Two parts: the `slate` crate an app calls around opening its main window, and the `slate` command that launches the app and collects the PNGs. Built for kaepora, midna and taskboard (GPUI through `gpui-kit` 0.7). macOS only.

## Take a screenshot

```sh
cargo install --path crates/slate-cli    # installs the `slate` command
slate shoot --out shot.png --size 1280x820 --wait 1500 -- path/to/app --its --args
```

| Option | Default | What it does |
| --- | --- | --- |
| `--out <png>` | required | Where the PNG goes, in points: a 1280x820 window gives a 1280x820 image. |
| `--size <WxH>` | the app's own size | The window size in points. |
| `--wait <ms>` | `1000` | Time from opening the window to the shot, for the app to load. |
| `--timeout <ms>` | `30000` | How long after the wait to give up on a shot. |

The command launches the app with `SLATE=1`, waits for the shot, scales it from device pixels back to points, writes the PNG and quits the app (SIGTERM, then a kill after 2 s). It prints the path, the size and how the window was captured.

## Drive it with keys and clicks

```sh
slate drive --steps steps.json --out shots --size 1280x820 -- path/to/app --its --args
```

A hidden window gets no key presses or clicks from macOS, so the app plays them itself from a steps file, saves a PNG for each `shot` step and quits. The command takes the same `--size`, `--wait` (time before the first step) and `--timeout` as `shoot`, checks the steps file before launching, writes each shot as `<out>/<name>.png` in points and fails with the step that went wrong. Each steps file is a test, and `--steps` takes several; [Run reports](#run-reports) says what a run prints and leaves in `<out>`.

```json
[
  { "click": { "x": 200, "y": 216 } },
  { "type": "Hello from Slate" },
  { "key": "cmd-k" },
  { "shot": "palette" }
]
```

| Step | What it does |
| --- | --- |
| `{"key": "cmd-k"}` | Presses keys, GPUI style (`cmd-shift-p`, `escape`, `j`). Several keys separated by spaces are pressed in turn: `"j j k"`. Runs the keymap in the focused element's key contexts, then types into the focused text field. |
| `{"type": "text"}` | Types the text one character at a time. |
| `{"click": {"x": 10, "y": 20}}` | Clicks a [place](#places): a point in the window, in points from its top left, or a node. Optional: `"button"` (`left`, `right`, `middle`), `"count"` (1 to 3, for double and triple clicks), `"modifiers"` (`"cmd-shift"`). The pointer stays there, so whatever is under it shows its hover. |
| `{"move": {"x": 10, "y": 20}}` | Moves the pointer to a point, for hover. |
| `{"hover": "send"}` | Moves the pointer onto a place, for hover. |
| `{"unhover": "send"}` | Moves the pointer off a node and out of the window, so nothing shows hovered. |
| `{"long_press": {"node": "send"}}` | Holds the left button on a place for `"duration"` ms (default 800, up to 60000), drawing as it's held, then releases it. |
| `{"scroll": {"x": 10, "y": 20, "dy": 200}}` | Scrolls whatever is under a place by points: positive `dy` scrolls down the page, positive `dx` right. Or by wheel ticks (`{"node": "inbox", "ticks": 3}`, negative goes up), or to an edge (`"to"`: `top`, `bottom`, `left`, `right`). |
| `{"scroll": {"until": "row-40"}}` | Scrolls until a node is in view, looking after each turn, for up to 10 s (`"timeout"`). Once the node is in the tree it scrolls straight to it; until then a stride at a time (80% of the area, or `dy`), back the other way once it stops moving. It scrolls over the place given, else the scroll area the node is in (its parent when macOS shows none), else the window's only one. |
| `{"drag": {"from": {"x": 10, "y": 20}, "to": {"x": 200, "y": 20}}}` | Presses the left button at one place, moves the pointer to another (`"to"`, found once the drag has started) or by an offset (`"by": {"x": 40, "y": 0}`) with it held and releases it there. Optional: `"moves"` (1 to 100, default 10), how many pointer moves it takes, each drawn before the next so drag handlers follow it; `"duration"` in ms for them all (up to 60000); `"modifiers"` held throughout. |
| `{"press_at": {"node": "card"}}` | Presses the left button on a place and holds it, so the steps after it see the app mid-drag. Optional: `"modifiers"`, held with it. A pointer step that presses the button itself (`click`, `long_press`, `drag`, `drop`) fails while it's held. |
| `{"move_to": {"node": "bin"}}` | Moves the pointer to a place. With the button held from a `press_at`, it's a drag's moves: `"moves"` (1 to 100, default 10) and `"duration"` (up to 60000 ms), as `drag` takes them. With nothing held, it's a move for hover. |
| `{"release": {}}` | Lets go of the button a `press_at` holds, where the pointer is. A test that ends with the button held lets go of it, with a warning in the report. |
| `{"drop": {"paths": ["notes.md"], "node": "attachments"}}` | Drops files on a place as if dragged in from the Finder: GPUI hands the element under it `ExternalPaths`. Paths are from the steps file's folder, and must exist. Only on GPUI's view, not a native one. |
| `{"menu": "View > Hide Sidebar"}` | Chooses an item in the app's menu bar by the menu titles and its own, `>` between them (`"File > Open Recent > notes.md"`). Fails when the item is disabled, isn't there (the message lists what is) or is one of macOS's own items. |
| `{"menus": "name"}` | Saves the menu bar as it would show now as `<out>/<name>.json`: each menu's items with their titles, shortcuts as macOS writes them (`⇧⌘A`), `enabled`, `checked`, separators and submenus. |
| `{"wait": 500}` | Waits, in milliseconds, for animations or loading. |
| `{"resize": "1024x700"}` | Resizes the window, in points. It stops at the app's own minimum size, as a person dragging its corner would. |
| `{"shot": "name"}` | Saves the window as `<out>/<name>.png`. Names are unique, with letters, digits, `-`, `_`, `.` and spaces. |
| `{"tree": "name"}` | Saves the window's accessibility tree as `<out>/<name>.json`. Shot, menus, tree and compare names are unique among them all. |
| `{"compare": "home"}` | Compares the window, or one node, with its saved picture ([screenshot baselines](#screenshot-baselines)). Only through the app's server. |
| `{"press": "send"}` | Presses a node the way VoiceOver does, so its click handler runs. Fails when the node can't be pressed or is out of the window's view. |
| `{"focus": "search"}` | Moves the keyboard focus to a node. Fails when it can't take focus. |
| `{"clear": "search"}` | Empties a text field, as `set_value` with `""` does. |
| `{"set_value": {"node": "volume", "value": 40}}` | Gives a node a value, text or a number: through accessibility when the node takes one (its `actions` have `set_value`, as a slider with a handler for it does), else, for text, by focusing it, selecting all and typing over it. Fails unless the node shows the value after. |
| `{"choose": {"node": "fruit", "option": {"role": "menu item", "label": "Pear"}}}` | Opens a popup or dropdown, waits for the option to show (up to 10 s, `"timeout"`) and chooses it. Each is pressed when it takes a press, else clicked. Without `"node"` it chooses in a popup that's already open. |
| `{"until": "results"}` | Waits until a node is in the tree, or until a [check](#checks) on it holds (`{"until": {"node": "send", "is": "enabled"}}`), drawing a frame and looking every 250 ms, up to 10 s or `"timeout"` ms (`{"until": {"node": "results", "timeout": 2000}}`). When it runs out, it fails with what it saw last. |
| `{"idle": {}}` | Waits until the app has settled: nothing left to draw or animate, no node [`busy`](#checks), and nothing the app [marked as loading](#wait-for-the-app-to-settle). Looks every 50 ms, up to 10 s or `"timeout"` ms (`{"idle": {"timeout": 3000}}`). When it runs out, it fails naming what was still busy: `still busy after 3000 ms: an animation is running; the app is loading the inbox`. |
| `{"expect": {"node": "send", "is": "enabled"}}` | Checks a node once, now: a [check](#checks). Fails with what it saw instead. |
| `{"wait_for_window": "Accounts"}`, `{"wait_for_window": {"window": "Accounts", "gone": true, "timeout": 3000}}` | Waits until a window with that title (or id, from the tree's `windows`) is open, or with `"gone": true` closed, looking every 50 ms, up to 10 s or `"timeout"` ms. When it runs out, it fails listing the windows that are open. |
| `{"close_window": {}}`, `{"close_window": {"window": "Accounts"}}` | Closes the window the `in_window` block it's in names, or the one it names by its title or id. |
| `{"click": {"node": "allow", "os": true}}` | `"os": true` on `click`, `long_press`, `scroll` or `drag` sends it as a real touch from the phone's OS instead of through the app ([touches the OS sends](#touches-the-os-sends)): a click is a tap (`count` taps, left button, no modifiers), a long press a swipe that doesn't move, a drag a swipe (default 300 ms), a scroll a swipe by `dx` and `dy` only. Only on an Android, simulator or iPhone connection, with `slate drive --to`. |
| `"back"`, `"home"` | Presses the phone's Back or Home button. On iOS, which has no Back button, `back` swipes in from the left edge. Only on an Android, simulator or iPhone connection. |
| `{"tap_os": "Allow"}`, `{"tap_os": {"label": "Allow", "timeout": 5000}}` | Taps something the phone's OS draws, which the app's tree never has, such as a permission prompt's button, found by its label on the OS's own screen ([OS labels](#tapping-what-the-os-draws-by-its-label)). Waits up to `timeout` ms (default 10 s) for it, then 1 s more for it to settle. Only on an Android, simulator or iPhone connection. |

`slate steps` prints every step and every `.slate` line, from the same list the test language reads: its syntax, an example and where it runs (`gpui`, `flutter-android`, `flutter-ios`, and `os` for [touches the OS sends](#touches-the-os-sends)). Words narrow it to the steps with all of them in, `slate steps long press`, and `--json` prints them as a list for an agent. `slate help --json` gives every command, its arguments and its subcommands as one JSON object, and `slate help drive --json` one command's. A test fails when a step in these tables or the `.slate` ones below is missing from the list.

`slate explain <name>` says what a name means: an exit code (`slate explain 3`), a server error code (`no_node`), a report status, a `slate.toml` key (`app.reuse`), an `[env.<name>]` key, a permission and its states, a need or a step; words list the names with all of them in, and `--json` prints them. `slate skill` prints a guide for an agent, built into the binary so it matches the slate that prints it: the loop from finding the app to a passing run, then a page a topic (`slate skill tests`, `slate skill run`); `--path` writes it as files an agent loads skills from. `slate capabilities` lists what slate can do, grouped, with the commands that do it. `slate init-agents` writes a block into the project's `AGENTS.md` and `CLAUDE.md` that points agents at these; `--print` prints it instead.

After each step Slate draws a frame, so the next click lands on what the window shows now. Before that it waits for the app to [settle](#settle-after-every-step) after a step that acts, up to 2 s, and 50 ms after any other step.

#### Places

A pointer step (`click`, `hover`, `long_press`, `scroll`, `drag`, `drop`) lands on a place:

| Place | Where |
| --- | --- |
| `{"x": 10, "y": 20}` | That point in the window. |
| `"send"`, `{"select": "button \"Send\""}`, `{"role": "button", "label": "Send"}` | The middle of a node, picked [by the tree](#drive-it-by-its-accessibility-tree). A step's options sit beside it: `{"node": "send", "count": 2}`. |
| `{"node": "volume", "at": 30}` | 30% along a node's long side: from the left of a wide one, from the bottom of a tall one, as a slider runs. |
| `{"node": "card", "at": {"x": 10, "y": 90}}` | That point in a node, in % from its top left. Either one left out is 50. |

Slate puts the pointer on a node, draws a frame and looks again. A node that moved in that frame (it went stale) is found again and aimed at once more, but only while its selector still picks exactly one node. A press the node turns down is tried once more the same way.

#### Checks

An `expect` step checks a node once, and an `until` step waits for a check to hold. A check is the node, [picked by the tree](#drive-it-by-its-accessibility-tree), and at most one condition beside it; with none, it's that some node matches.

| Condition | Holds when |
| --- | --- |
| `"is": "visible"` | One node matches and its middle shows: in the window, not scrolled out of its scroll area. |
| `"is": "hidden"` | No node that matches shows, or none matches at all. |
| `"is": "enabled"`, `"disabled"`, `"focused"`, `"checked"`, `"selected"` | The one node that matches is. After the step that changed the state, its area has to look different too ([a state change has to show](docs/visible-state.md#a-state-change-has-to-show)). |
| `"is": "empty"` | The node has no text. |
| `"text": "Hello"` | The node's text is exactly that. Or `{"equals": …}`, `{"contains": …}`, `{"starts_with": …}`, `{"matches": "^Hel+o"}` (a regex). Case counts. |
| `"count": 3` | That many nodes match. Or `{"at_least": 3}`, `{"at_most": 3}`, `{"between": [1, 3]}`. |
| `"value": 40` | The node's text is the number 40. Or `{"greater": 30}`, `{"less": 50}`, `{"between": [30, 50]}`. Only a plain number reads: `"40 %"`, `"1,000"` and `""` are not numbers, and fail. |
| `"shows": "3"` | The text drawn in the node's area contains it, read from a fresh shot with the Mac's Vision, not from the tree ([shows](docs/visible-state.md#reading-the-drawn-text-with-shows)). Case counts. Needs the `slate` command; a miss says what it read: `"unread-badge" doesn't show "3": it reads "8"`. |

Every `is` takes `not` (`"is": "not focused"`) and every text test a `not_` (`{"not_contains": "error"}`). A node's text is its value when it has one (what a text field holds), else its label. Every condition but `count` and `hidden` needs exactly one node to match.

A check that fails says what it saw: `Button "Send" (id "send") at 24,245 is disabled`, or `24 nodes are row in #inbox: …`, or, when no node matched, the nodes most like what it named: `no node is "clickr" after 600 ms; nearest: Button "Clicked 0 times" (id "clicker") at 24,245.5`.

A check judges only what the screen shows. [docs/visible-state.md](docs/visible-state.md) has the rules the checks are built to: the states the tree reports, a state change that has to show in the node's pixels, `visible`, reading the drawn text with `shows`, and `assume` for script values. Its [Where it stands](docs/visible-state.md#where-it-stands) says how much of each is built.

### Drive it by its accessibility tree

GPUI builds an accessibility tree with AccessKit from the elements that have both an `.id(...)` and a `.role(...)`, the tree VoiceOver reads. Slate reads it the same way, inside the app's own process, so a drive can find a control by name rather than by where it is on screen, and wait for it to show up rather than for a fixed time:

```json
[
  { "until": { "role": "label", "label": "Loaded" } },
  { "press": "send" },
  { "focus": { "role": "list", "label": "Inbox" } },
  { "click": { "node": "row-3" } },
  { "press": { "select": "row in #inbox :has(#unread-dot) first" } },
  { "tree": "after-send" }
]
```

A node is picked by its accessibility id (`"send"`), by any of `id`, `role` and `label` together, or by a selector (`{"select": "..."}`). A role matches the app's name for it (`Role::ListItem` is `listitem`) or macOS's (`Group`), without case, spaces or dashes. Ids and labels match exactly. A step fails when no node matches, and when more than one does, listing them, so it never acts on one by chance.

#### Selectors

A selector says which nodes, the way a person would describe them. It's checked when the steps file is read: one that doesn't read, or that names a property a node doesn't have, stops the drive with the column it went wrong at, never picking more than was meant.

| Selector | Picks |
| --- | --- |
| `#send` | The node whose id is `send`. Quote an id with other characters: `#"row 3"`. |
| `button`, `*` | Nodes with that role; any node. |
| `button "Send"` | A button labelled exactly `Send`. A label on its own, `"Send"`, is any node with it. |
| `row ~"lunch"` | Whose label holds `lunch`, in any case. |
| `row ^"Re:"` | Whose label starts with `Re:`. |
| `row /^Invoice \d+$/i` | Whose label the regex matches. Flags: `i`, `m`, `s`, `x`. |
| `[value="3"]`, `[id~="row"]`, `[label^="Re"]`, `[label=/x/]` | Any text property: `role`, `mac_role`, `id`, `label`, `value`, `view`, `source`, or `actions` (one of them). |
| `[value]`, `[!value]` | Has the property, or not. |
| `[x=10]`, `[width=8]` | Its frame, in window points. |
| `[enabled]`, `[!focused]`, `[checked=false]` | A state: `enabled`, `disabled`, `focused`, `selected`, `checked`, `expanded`, `busy`, `invalid`, `current`, `hidden`, `clipped`. |
| `row in #inbox` | A row anywhere inside `#inbox`. |
| `#list > row` | A row directly inside `#list`. |
| `label "To" + textinput` | The text field right after the label, among its siblings. |
| `parent of #unread-dot` | The node holding it. |
| `row:has(#unread-dot)`, `row:has(> image)` | A row with an unread dot anywhere inside it, or directly. |
| `button:not([enabled])`, `*:is(#ok, #cancel)` | Not, or any of, other selectors. |
| `row:parent-is(#inbox)` | A row whose parent is `#inbox`. |
| `row in #inbox first` | Then picks: `first`, `last`, `nth 2`, `nth-last 2`, `2..4`, `odd`, `even`, counting from 1 in the order the tree shows them. |
| `button "OK", button "Done"` | Either. |

Filters written after a space at the end of an `in` apply to what it finds, so `row in #inbox :has(#unread-dot) first` is the first row with an unread dot, while `row in #inbox:has(#unread-dot)` looks in an inbox that has one.

Hidden nodes, and everything inside them, are skipped unless the selector asks for `[hidden]`. A node whose middle is outside the window, or scrolled out of a scroll area or list it's in, is `clipped`: it's found, but can't be pressed or clicked until a step scrolls to it.

A `tree` step's file holds the window's nodes, each with:

| Field | What it is |
| --- | --- |
| `role`, `mac_role` | What it is, as the app named it (`Label`) and as macOS does (`StaticText`). |
| `id` | Its `.accessibility_id(...)`. |
| `label`, `value` | Its text and what it holds. |
| `frame` | Where it is, in window points from the top left. |
| `selected`, `checked`, `expanded`, `busy`, `invalid`, `current` | Its states, each written only when the app set it (`.aria_selected(...)`, `.aria_toggled(...)`, `.aria_expanded(...)`; a web view's `aria-busy`, `aria-invalid`, `aria-current`). [docs/visible-state.md](docs/visible-state.md) has what each means. |
| `enabled`, `focused`, `hidden`, `clipped` | Whether it takes input and has the keyboard focus, and the last two only when set. Slate doesn't read `hidden` from macOS yet. |
| `actions` | `press`, `focus`, `set_value`: what a step can do to it through accessibility. |
| `view`, `source` | The GPUI view that rendered it and where it was built (`src/inbox.rs:42:9`, debug builds only), where Slate can pair macOS's nodes with GPUI's. |
| `children` | The nodes inside it. |

For an app to show up, give each control an id, a role, a label and an accessibility id:

```rust
div()
    .id("send")
    .role(Role::Button)
    .aria_label("Send")
    .accessibility_id("send")
    .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
```

Text in a plain string child isn't a node of its own, so a control needs `.aria_label(...)` to have a label. A text field is a node through the `InputBase` frame around its `Input`, which gives it the `TextInput` role; give the frame a label, an accessibility id, the field's focus handle and its value, and a `focus` step then types into it:

```rust
InputBase::new("message")
    .accessibility_label("Message")
    .accessibility_id("message")
    .aria_value(state.read(cx).value())
    .track_focus(&state.read(cx).focus_handle(cx))
    .child(Input::new(&state))
```

An `Input` in a plain `div` has no node. A node scrolled out of view is in the tree but can't be pressed or clicked until a step scrolls to it.

### Menus

An app under Slate never gets the menu bar on screen, since macOS gives it only to the app in front. Its menus are still built, though. Slate makes the hidden window the app's main window, which needs no activation, so GPUI sends menu choices to it and checks which items are enabled against it. A `menus` step updates each menu the way opening it does and reads the result. A `menu` step chooses an item the way a click in the menu bar does. Neither one ever opens a menu on screen.

### Web views

When an app lays a native view over its GPUI view, such as a `wry` WKWebView for HTML mail, GPUI never sees the clicks and keys that land on it. Slate looks up which view is under the point, as the window does. When that's the app's own native view, a `click`, `move` or `drag` goes to it as AppKit mouse events, and a click gives it the keyboard. While a native view has the keyboard, `key` and `type` go to it as AppKit key events for a US keyboard. A key with `cmd` or `ctrl` is tried as a key equivalent first, on the window's views and then on the menu bar. A click back on GPUI's view gives the keyboard back to GPUI. Only the left button clicks in a web view, since its context menu would stay open. `scroll` always goes to GPUI.

For the steps to behave as they would for a person, GPUI has to treat the hidden window as the key window: focus listeners, text cursors and hover all wait for it. Slate gives that one window a subclass whose `isKeyWindow` answers yes and tells GPUI it became key. macOS itself never makes it key and never activates the app, so the app you're using keeps focus and your own keys never reach the hidden one.

The same subclass says the window can be seen: its `occlusionState` answers visible. A web view stops drawing in a window macOS reports as covered, as one below the desktop is, so without this every shot after the first shows the web view blank.

#### A web view's page in the tree

AccessKit answers only for GPUI's own nodes, and a web view's page lives in WebKit's content process, so macOS's tree in the app has nothing inside a web view. Slate asks the page itself. Before each read of the tree (a `tree` step, a wait, an `expect`, a step on a node), it runs a script in every web view that shows, with `-[WKWebView evaluateJavaScript:inFrame:inContentWorld:completionHandler:]` in WebKit's default client world. That world is apart from the page's own scripts, and runs even when the page's JavaScript is off. Each web view comes into the tree as a `WebArea` node in the window's node, after GPUI's nodes, with the page's title as its label and its frame as its own. Under it are the page's elements, nested as in the page and in its order, open shadow roots included (a declarative `<template shadowrootmode="open">` too):

- links, buttons, `summary` and `details`, fields (`input`, `textarea`, `select` and its options), images with `alt`, headings and dialogs;
- any element with a `role`, a `tabindex`, an `id`, an `aria-label`, an `onclick` or `contenteditable`.

| Field | From |
| --- | --- |
| `id` | The element's `id` attribute. |
| `role`, `mac_role` | Its ARIA role, else its tag's, as AccessKit and macOS name it: a link is `Link`, a summary `DisclosureTriangle`, a text field `TextInput` (`TextField` to macOS), a textarea `MultilineTextInput` (`TextArea`), anything else `GenericContainer` (`Group`). |
| `label` | `aria-label`, `aria-labelledby`, an image's `alt`, a field's `<label>` or placeholder, `title`, else its text for a link, button, summary, heading, tab, option or an element with nothing picked inside it. |
| `value` | What a field holds; a select's chosen option. |
| `checked`, `selected`, `expanded` | A checkbox or radio, an option, a details and its summary, or the `aria-` attributes. |
| `frame` | `getBoundingClientRect`, in window points through the web view's frame and page zoom. |
| `enabled`, `focused` | Not `:disabled` or `aria-disabled`; the element with the keyboard, inside shadow roots. |
| `hidden` | Not drawn (`display: none`, inside a closed `details`, `visibility: hidden`) or `aria-hidden`. |
| `actions` | `press` for links, buttons, summaries, checkboxes and the like or an `onclick`; `focus` for what takes the keyboard; `set_value` for a field that isn't read-only. |

A node whose middle is outside the web view, scrolled out of the page, is `clipped`, as one scrolled out of a scroll area is. Steps work on them as on GPUI's: `press` runs the element's `click()`, `focus` gives the web view the keyboard and focuses the element, so `type … into` types into it, and `set_value` sets the field's value through its own setter and fires `input` and `change`. A `click` on one lands at its middle as a mouse click on the web view. Only the page's main frame is read, not its iframes, and a page that doesn't answer in 2 s (it's busy, or loading) shows as an empty `WebArea`. [`web.nodes.slate`](crates/slate/examples/web.nodes.slate) drives the web example this way.

## Write tests in .slate files

A `.slate` file says the same steps in fewer words, several tests to a file. `slate drive --steps` and `slate check` take it wherever they take a steps file:

```text
// Comments run to the end of the line.
app {
  run "target/release/examples/hello" "--sample"
  size 800x500
}

test "typing and clicking" @smoke @nodes {
  wait for label "Built in render" within 3s
  type "Typed by node" into #message
  tap #clicker
  expect text(#clicker) == "Clicked 1 times"
  expect count([id^="row-"] in #rows) >= 20
  shot "after"
}
```

Each `test "name" { … }` block is a test, with its steps one to a line between its braces. Names are unique in a file. `@tags` after the name pick which tests run: `--tags smoke,inbox` runs only those tagged `@smoke` or `@inbox` (or give it again), and `--exclude-tags slow` leaves out those tagged `@slow`. `-t "sends"` (`--test`) runs only the tests whose name has that in it, any case; give it again for any of several. A run that leaves no test stops before anything plays (exit 2). A node in a line is a [selector](#selectors) written straight in: `#send`, `button "Send"`, `row in #inbox :has(#unread-dot) first`. A duration says its unit: `300ms`, `3s`, `1.5s`.

| Line | Step |
| --- | --- |
| `click #send`, `click #volume at 30%`, `click #card at 10%, 90%`, `click at 120, 40` | `click` on a [place](#places): a node, how far along it or a point in it, or a point in the window |
| `double click #pad`, `triple click`, `right click`, `middle click`, `… with cmd-shift` | `click` with a `count`, `button` and `modifiers` |
| `hover #pad`, `unhover #pad`, `move to 10, 20` | `hover`, `unhover`, `move_to` |
| `long press #pad`, `long press #pad for 1s` | `long_press` |
| `tap #clicker` | `press`: the node's own press action |
| `focus #message`, `clear #message` | `focus`, `clear` |
| `type "hi"`, `type "hi" into #message` | `type`; with `into`, a `focus` first |
| `press cmd-k`, `press j j enter` | `key` |
| `set #volume to 40`, `set #message to "text"` | `set_value` |
| `choose menuitem "Pear" from #fruit within 2s` | `choose`; without `from`, in a popup already open |
| `scroll #rows down 2`, `up 2`, `by 0, 120`, `to top` (`bottom`, `left`, `right`) | `scroll` by wheel ticks, points or to an edge |
| `scroll until #row-20 within 5s`, `scroll #rows until #row-20` | `scroll` with `until` |
| `drag #chip to #bin`, `drag #chip by 40, 0 over 200ms with alt` | `drag` |
| `press #card`, `press at 10, 20 with alt`, `move to #bin over 300ms`, `release` | `press_at`, `move_to`, `release`: a drag in stages, with `wait for`, `expect` or `shot` between them. `press` holds the button when a place follows it, else presses keys |
| `drop "a.md", "b.txt" on #files` | `drop` |
| `menu "View > Hide Sidebar"`, `menus "bar"`, `resize 1024x700` | `menu`, `menus`, `resize` |
| `wait 300ms` | `wait` |
| `wait for <check>`, `wait for <check> within 3s` | `until` |
| `wait for idle`, `wait for idle within 3s` | `idle`. In a test with a value named `idle`, `wait for idle` waits on that value |
| `wait for window "Accounts"`, `wait for window "Accounts" to close within 3s` | `wait_for_window`: until a window with that title or id is open, or closed, up to 10 s. In a test with a value named `window`, it waits on that value |
| `close window`, `close window "Accounts"` | `close_window`: the window the `in window` block it's in names, or the one with that title or id |
| `expect <check>` | `expect` |
| `shot "name"`, `tree "name"` | `shot`, `tree` |
| `compare "home" of #card tolerance 8 allow 0.5% mask #clock mask #date` | `compare` ([screenshot baselines](#screenshot-baselines)) |
| `check accessibility`, `check accessibility skip "a11y.skip"` | `accessibility`: fails on what [the accessibility checks](#check-an-apps-accessibility) find |
| `record "typing" as gif` (or `mp4`), `stop record "typing"` | `record`, `stop_record` ([run reports](#run-reports)) |
| `settle off`, `settle on` | `settle`: whether each step that acts waits for the app to be idle after it, for the rest of the test ([settle after every step](#settle-after-every-step)) |
| `tap #allow like a finger`, `tap at 120, 40 like a finger`, `double click #pad like a finger`, `long press #pad for 1s like a finger`, `scroll #rows by 0, 300 like a finger`, `drag #chip to #bin over 400ms like a finger` | the step with `"os": true`: a real touch from the phone's OS ([touches the OS sends](#touches-the-os-sends)); `tap … like a finger` is a `click` |
| `back`, `home` | `back`, `home`: the phone's buttons |
| `tap os "Allow"`, `tap os "Don't Allow" within 5s` | `tap_os`: what the phone's OS draws, by its label (10 s when it doesn't say `within`) |

A check is a node and what holds of it ([checks](#checks)):

| Check | Holds when |
| --- | --- |
| `#send` | A node matches. |
| `#send is enabled`, `is not focused`, `is visible`, `is hidden`, `is empty` | Its state: `visible`, `hidden`, `enabled`, `disabled`, `focused`, `selected`, `checked`, `expanded`, `busy`, `invalid`, `current`, `empty`, each also after `is not`. A state other than `enabled`, `disabled` and `focused` fails either way on a node the app gave no such state. After the step that changed a state, the node's area has to look different too, or it fails with crops from before and after ([a state change has to show](docs/visible-state.md#a-state-change-has-to-show)). |
| `text(#message) == "Hi"`, `!= "Hi"` | Its text is, or isn't, exactly that. |
| `text(#message) contains "by"`, `starts with "Hi"`, `matches /^Hi \w+$/i`, `is empty` | A text test, each also after `not`. A regex is between slashes, `\/` for a slash, with flags `i`, `m`, `s` and `x` after it. |
| `count(row in #inbox) == 3`, `>= 3`, `<= 3`, `> 2`, `< 4`, `between 1 and 3` | How many nodes match. |
| `number(#volume) == 40`, `> 30`, `< 50`, `between 30 and 50` | Its text is that number. |
| `#unread-badge shows "3"` | The text drawn in it contains that, read from the screen. |

A word followed by `(` is one of these; `text "Hello"` without one is a selector, a text node labelled "Hello".

The `app` block, one to a file, says the app the file's tests drive, as a [project file's](#a-project-file-app-instances-and-parallel-runs) `[app]` does, and wins over it; flags win over both. A path in it is read from the `.slate` file's folder:

```text
app {
  run "bin/my-app" "--data" "${data}"   // the program, then its arguments
  size 1280x820
  port 7600
  shown false
  reuse true
  env MODE "test"
  time 2026-03-14T09:26                 // the time and look, without quotes
  zone Europe/Berlin
  appearance dark
  accent #1e88e5
  text_size 1.5
  locale de-DE
}
```

The last six are [the time and look](#the-time-and-look-a-run-sets).

Every problem in a file is found before anything runs, and a file with one stops the whole run (exit 2), naming its line and column and pointing at it:

```text
✗ tests/inbox.slate:4:3: `wigle` isn't a step: a line is click, double/triple/right/middle click, hover, …
    wigle #row-3
    ^
tests/inbox.slate:5:31: expected how many nodes, not `>`
    expect count(row in #rows) >> 3
                                ^
```

### Values and data

A test can remember what the app shows and work with it. `let` names a value for the rest of the test: text, a number, `true` or `false`, a list, a record, or a node. A name used before its `let`, or from another test, is a problem in the file, found before anything runs:

```text
test "marking one read" {
  let unread = number(#unread-badge)
  tap row in #inbox :has(#unread-dot) first
  expect number(#unread-badge) == unread - 1

  let mail = find row in #inbox { subject: text(#subject), dots: count(#dot), id: .id }
  let busiest = mail | filter .dots > 0 | sort by .dots desc | first
  expect busiest.subject starts with "Re:"
  expect mail.subject contains "Lunch?"

  let users = shell json "cat fixtures/users.json"
  let who = random users
  type who.name + " " + who.age into #search
  wait for count(row in #results) >= 1 within 3s
  set #volume to number(#volume) / 2
}
```

| Value | What it is |
| --- | --- |
| `"text"`, `42`, `-1.5`, `true`, `null`, `[1, 2, 3]`, `{name: "Ann", age: 3}` | Inline data. |
| `text(#sel)`, `number(#sel)`, `count(#sel)`, `node(#sel)` | Read from the app's tree as the line plays: a node's text (its value, else its label), that text as a number, how many nodes match, the node itself. |
| `find <selector>` | The list of nodes that match. With `{ name: <value>, … }` after it, a record for each: a selector in a field is looked for inside that match, and `.label`, `.id` (any of role, id, label, value, text, hint, selected, checked, expanded, enabled, disabled, focused, busy, invalid, current, hidden, frame, x, y, width, height, center) read the match itself. |
| `shell json "<command>"` (`csv`, `text`) | A command's output, run by `sh` in the test file's folder: JSON as values, CSV as a list of records by its header row, text as text. It has 30 s and 1 MiB of output; past either it is stopped with every process it started. A command that fails stops the test (exit 3). |
| `shell result "<command>"` | `{ code, stdout, stderr }`: the exit code and what it printed. A non-zero exit is no error here; a timeout or too much output still stops the test. |
| `shell … env { NAME: value }` | Variables the command sees (numbers and booleans as text, records and lists as JSON). |
| `shell … input <value>` | Its stdin: text as it is, records and lists as JSON. |
| `shell … timeout 2m` | Its own time limit instead of 30 s, at most `10m`. On a `shell` line this is the command's option, not a line-level `timeout`. Options come after the command, in any order, once each. |
| `file json "<path>"` (`csv`, `text`) | A file read as data, like `shell json` but with no command: the path is from the test file's folder, `${…}` is filled in, and it may be 1 MiB (`json`, `csv` as records by the header row, `text` as text). A missing or unreadable file, or one that isn't what it's read as, stops the line. |
| `env("NAME")`, `env("NAME", "default")` | A variable of the environment `slate` runs in. With no default, a variable that isn't set stops the line; the default is any value, and only worked out when it's needed. |
| `http get "<url>"` (`post`, `put`, `patch`, `delete`) | A request: `{ status, headers, body }`. The URL starts with `http://` or `https://`; https checks the server's certificate against the usual public roots. Header names are lowercase, and a header sent twice is one value joined with `, `. The body is read as JSON when the reply's `content-type` says JSON (`application/json`, `…+json`; empty is `null`), else as text, up to 10 MiB. Any status is a reply: a `404` or a `500` doesn't stop the test, so check it with `assume r.status == 200`. A redirect isn't followed: its `3xx` and `location` header are the reply. No reply in time, a host that isn't found, a refused connection or a bad certificate stops the test. |
| `http … headers { Name: value }` | Headers to send; a name with anything but letters, digits and `-` goes in quotes: `headers { "X-Api-Key": key, Accept: "application/json" }`. |
| `http … body <value>` | What to send: a record or a list as JSON (with `content-type: application/json` unless the headers say another), text as it is (`text/plain`), a number or boolean as text. |
| `http … timeout 10s` | Its own time limit instead of 30 s, at most `10m`; like `shell`'s, not a line-level `timeout`. Options come after the URL, in any order, once each. |
| `random <list>`, `random between 1 and 6` | A pick from the run's seed (below). |
| `now`, `now + 3d`, `now - 2h`, `3d`, `date "2026-01-05"` | A date-time, to the second, in UTC. `now` is when the test began: the same all through it, and the first line that reads it says it in the report (`now is 2026-12-15T10:20:30Z`). A span is a number with a unit: `ms`, `s`, `m`, `h`, `d`, `w` (`1.5h`). A date-time plus or minus a span is a date-time, two date-times subtract to a span, spans add and subtract, and a span times or divided by a number is a span; `now + 3` with no unit is an error. `date "…"` reads `2026-01-05`, `2026-01-05T09:30`, `2026-01-05 09:30:15` or `2026-01-05T09:30:15.250Z`. Date-times compare with `==`, `<`, `between … and …` (text that reads as a date works on one side), and write as `2026-12-15T10:20:30Z` in text. |
| `uuid` | A random version 4 id, from the run's seed. |
| `random email`, `random name`, `random text 12`, `random digits 6` | Made-up text from the run's seed: `ada.chen482@example.com`, `Ada Chen`, 12 characters of words, 6 digits as text (they may start with 0). The count is 1 to 10000. If a variable is called `email`, `name`, `text` or `digits`, `random <that word>` picks from it instead. |
| `a + b`, `-`, `*`, `/ `, `(…)`, `-a` | Arithmetic. `+` joins text when either side isn't a number, and joins lists. A `/` needs a space after it (a `/` right before text starts a regex). |
| `name`, `name.field`, `list.field` | A value, a record's field or a node's, or that field of each item of a list. A node's `.frame` is `{x, y, width, height}` and `.center` is `{x, y}`, in window points from its top left (Mac and Flutter alike); `.x`, `.y`, `.width` and `.height` read one of them as a number: `expect node(#panel).width > 300`. |
| `list[0]`, `list[-1]`, `record["first name"]`, `list[1..3]` | An item by its place, counted from 0 (negative counts from the end), a record's field by its key in quotes, or a range of items with both ends in. The place can be any value that works out to a whole number, and indexes chain: `data.items[0].tags[-1]`, `map .tags[0]`. A place past the list's end, or a key the record lacks, stops the line and says the index and the list's length, or the keys it has. The `[` comes straight after the value, no space. |

A `|` after a value passes it through stages, which work on each item of a list where that makes sense; in a stage `.field` (or `it`) is the item:

| Stage | Gives |
| --- | --- |
| `filter <condition>` | The items it holds for: `filter .dots > 0`, `filter .name matches /^A/`. |
| `sort`, `sort by .field`, `… desc` | The items in order, numbers or text. |
| `map <value>` | A value for each item: `map .subject`, `map it * 2`. |
| `capture /(\d+)/` | The regex's first group (or the whole match) in the text. |
| `as number`, `as text` | The text as a number, or the value as text. |
| `trim`, `upper`, `lower`, `replace /re/ with "x"`, `replace "a" with "b"` | The text changed. |
| `lines`, `first`, `last`, `count` | The text's non-empty lines; a list's first or last item; how many items. |
| `keys`, `values` | A record's field names, or its values, as a list, in the order the record has them (a JSON object's order is the file's). |
| `has "key"` | `true` when a record has that key, or a list has that item: `assume user | has "email"`. |
| `join ", "`, `split ","` | A list's items as one text with the separator between; a text cut at each separator into a list. |
| `unique`, `flatten` | A list without repeats (the first of each stays); a list of lists as one list, one level down. |
| `sum`, `min`, `max` | The total, least or most of a list of numbers (text that reads as a number counts). `sum` of nothing is 0; `min` or `max` of nothing fails the line. |
| `round`, `round 2` | A number (or each in a list) rounded to a whole number, or to that many places (0 to 15). |
| `length` | How many characters a text has, or items a list has. |
| `format "yyyy-MM-dd"` | A date-time as text (each one of a list). Fields: `yyyy` `yy` `MM` `dd` `HH` `mm` `ss` `SSS`; `'text'` in single quotes is kept as it is, other punctuation too; any other letter is an error. `now + 3d \| format "yyyy-MM-dd"` is `2026-12-18` today. |

`log <value>` puts a value in the report: the line reads `log x → <value>` (up to 4000 characters) in `report.json` and `report.html`, and in `--format verbose` and `ndjson` output. `save <value> to "name.json"` writes it into the run folder and lists the file with the test's other saved files in `report.json` (kind `data`) and `report.html`. The name ends in `.json` (any value, pretty-printed), `.csv` (a list of records, header from every key in the order first seen) or `.txt` (text, or a list as one line each), and `${…}` in it is made file-safe the way a shot's name is. A secret's value is masked in both `log` and `save`.

```text
  let users = file csv "fixtures/users.csv"
  let token = env("API_TOKEN", "none")
  log users | count
  save users | filter .age > 30 to "adults-${token}.json"
```

`null` is no value, as JSON has it: a `null` in a command's JSON stays `null` (it used to read as empty text), and a report shows it as `null`. It equals only `null`, `is empty` holds for it, `+` joins it into text as nothing, and a value written back out as JSON writes it as `null`. `a ?? b` is `b` when `a` is a missing field, a key a record lacks or `null`, else `a`: `let nick = user.nick ?? user.name`. Without it a missing field still stops the line. `??` binds looser than `+` and tighter than `|`, and `a ?? b ?? c` tries each in turn. Any other problem in `a`, like an index past a list's end, still stops the line.

`expect` and `wait for` take a condition on values as well as a [check](#checks): `==`, `!=`, `>`, `<`, `>=`, `<=`, `between … and …`, `contains`, `starts with`, `matches /re/`, `is empty`, each test also after `not`. Two numbers, or a number and text that reads as one, compare as numbers; lists and records compare item by item. `type` and `set` take a value too. In the report each `let`, `type` and `set` line shows what it worked out (`let unread = number(#unread-badge) → 3`), cut short past 200 characters.

A check judges the screen: the subject of `expect` or `wait for`, its left side, has to come from the app, as a node check, `text()`, `number()`, `count()`, `node()` or `find` does, or a value worked out from one. A script's value (a shell line, a file, a request, `env()`, made-up data, or a `let` of one) is fine on the right, and `slate check` flags it on the left. To check one for itself, say `assume r.status == 200`: it takes the same conditions, never counts as a UI check, doesn't wait, and stops the test as an error (exit `3`), not a failure, when it doesn't hold. See [the visible-state rules](docs/visible-state.md#screen-values-and-script-values).

#### Values in text, selectors and commands

`${…}` puts a value into a string, a selector or a shell command, filled in as its line plays. Any line of a test, function or hook takes one: a step, a `let`, a call, a `return`, and the first line of a `for`, `if` or `else if`. Inside goes a name and its fields or indexes, `${who}`, `${who.name}`, `${users[0].id}`, `${row["first name"]}`, and nothing else: work anything more out with `let` first. The name is a `let`'s, a `for` loop's or a function's parameter from the lines before, a `before all` block's `let` (below), or `test` in a `before each` or `after each` hook (`${test.name}`). `$$` is a `$`.

```text
test "each row opens" {
  let users = shell json "cat fixtures/users.json"
  for i in 1..3 {
    tap #row-${i}
    expect text(#title) == "Row ${i}"
  }
  for row in find row in #inbox {
    tap text "${row.label}"
    shot "opened ${row.label}"
  }
  type "${users[0].name}" into [id="name-${users[0].id}"]
  let gone = shell text "rm -f out/${users[0].name}.json && echo done"
}
```

How a value goes in depends on where it goes:

| Where | How it goes in |
| --- | --- |
| A string: `type`, `expect`, `menu`, a value | As it is. A list or a record isn't text: the line fails and says so. |
| A shot's, tree's, menus' or recording's name, a `compare` | Made safe for a file name: anything but letters, digits, `-`, `_`, `.` and spaces becomes `-` (`shot "${test.name}"` in a test called "tap, type and switch" saves `tap- type and switch.png`). |
| A selector, in its quotes: `text "${name}"`, `[id="${id}"]` | With `"` and `\` escaped, so it is still one string. |
| A selector, bare: `#row-${n}` | Letters, digits, `-` and `_` only: anything else fails the line and says to quote it. |
| A `shell` command | Quoted for `sh`, so it's one word of data: `$(…)`, quotes, `;` and newlines in a value never run. |
| A `shell` command's `env` and `input` | As it is: they never go through `sh`. |
| An `http` URL | Before its path (`${base}/users`, `http://localhost:${port}/`) as it is; in its path, query or fragment percent-encoded, so `/users/${name}` with `a b/c` asks for `/users/a%20b%2Fc`. |
| An `http` request's `headers` and `body` | As it is. |
| A regex | Not at all: `${…}` in a regex is a problem in the file. Match a value with `==`, `contains` or `starts with`. |

A [run variable](#a-project-file-app-instances-and-parallel-runs) is filled in first, before the file is read, as text: `${password}`, `${port}`. A secret's value stays `***` in the report wherever it's filled in. So does what an `http` request sends or gets that looks secret: a URL's password, and a query parameter, header (`Authorization`, `Cookie`, `Set-Cookie`, `X-Api-Key`, …) or JSON field (at any depth, in what was sent or what came back) whose name has `authorization`, `token`, `secret`, `password`, `apikey`, `session`, `cookie`, `credential` or `privatekey` in it (case, `-` and `_` aside) or ends in `auth`: from that line on, its value is `***` in every report line, problem and file `save` writes. A `${…}` naming neither a run variable nor a value, or a `let`, loop variable or parameter named like a run variable, is a problem in the file, found before anything runs. `slate check` and the editor find both, the editor completes the names inside `${`, and hovering on one says where its value comes from.

A line with values in it reads the tree as it plays, so it needs the app's server: a test with one doesn't play in an app that doesn't serve. A plain check, or `type` and `set` with written-out text or a number, still does.

#### One test per row of data

`for row in <value>` after a test's name (and its tags) makes it a test for each item of a list: each row is a test of its own, with its own name, report entry and place in a `--parallel` run, and `row` is that item in its lines. `${…}` in the name names each row from its item:

```text
test "signs in as ${u.name}" @smoke for u in file json "fixtures/users.json" {
  type "${u.email}" into #email
  tap #sign-in
  expect text(#greeting) == "Hi ${u.name}"
}
```

With `[{name: "Ann", …}, {name: "Bo", …}]` in the file, that's two tests, `signs in as Ann` and `signs in as Bo`. A name with no `${…}` gets the row's place, from 0: `test "checkout" for n in 1..3` is `checkout [0]`, `checkout [1]` and `checkout [2]`.

- The value is a list, a range, `file json` or `csv`, `shell json` or `csv`, or anything worked out from those (`shell text "ls fixtures" | lines`); a [run variable](#a-project-file-app-instances-and-parallel-runs) fills in as it does anywhere. It is worked out once per run, before any test plays and before an app starts, so a command runs once, and the value can't read the app's tree (`text(#…)`, `find`, a selector) or a `before all` block's values, which aren't set yet: either is a problem in the file. The test's lines see both the row and those values. Only the tests the run picks are worked out: a test that `--tags` or `--exclude-tags` leaves out never runs its command.
- A value that isn't a list, an empty list, a command or file that fails, or a `${…}` that doesn't work out for a row stops the run before anything plays (exit 2), naming the test's line.
- Its tags go on every row. `-t` picks a row by its name (`-t "as Bo"`) or every row by the name as written (`-t 'as ${u.name}'`).
- Each row's name is made file-safe, like a shot's name, and two rows of a test can't share one: give the name something that tells them apart, like `${u.id}`. A row named like a test in another file gets `-2` after its name, as any test does.
- The row's name is the test's own inside it, so `${test.name}` in a `before each` or `after each` hook is the row's. `report.json` and the `ndjson` events give each row's `template`, the name as written.
- `slate check` reads the line without running anything. In VS Code the test explorer shows the test once, and a run puts each row under it.

Every run says its seed first (`seed 440762228 (replay with --seed 440762228)`), and keeps it in `report.json`; `--seed 440762228` makes every `random` pick (and every `uuid`) the same as in that run; `now` is the clock, so it isn't replayed. Each test's picks come from the seed and the test's name, so they don't change when tests around it do.

[`hello.values.slate`](crates/slate/examples/hello.values.slate) drives the hello example with values:

```sh
slate drive --steps crates/slate/examples/hello.values.slate --size 800x500 -- target/release/examples/hello
```

[`hello.nodes.slate`](crates/slate/examples/hello.nodes.slate) is the hello example's node drive as a test file, with [`hello.actions.slate`](crates/slate/examples/hello.actions.slate) and [`hello.checks.slate`](crates/slate/examples/hello.checks.slate) beside it:

```sh
slate drive --steps crates/slate/examples/hello.nodes.slate --size 800x500 -- target/release/examples/hello
```

### Functions, screens and blocks

A file can name what its tests do over and over, and the parts of the app they do it to:

```text
alias send = button "Send"
screen inbox, mail = #inbox {
  compose = button "Compose"
  rows = row in #mail-list
  toolbar = #toolbar {
    archive = button "Archive"
  }
}

fn write_to(who, subject = "Hi") {
  tap inbox.compose
  type who into #to
  type subject into #subject
  tap send
}

test "sending" {
  write_to("ann@example.com")
  for who in ["bob@example.com", "cy@example.com"] {
    write_to(who, "Lunch?")
  }
  for row in inbox.rows {
    expect row.label != ""
  }
  tap mail.toolbar.archive timeout 2s
}
```

- `alias name = <selector>` names a selector. `screen name = <selector> { … }` names one too, with fields inside it: each field's selector is looked for inside its screen's, and a field with `{ … }` has fields of its own. `inbox.compose` reaches a field by its path. More names after a comma (`screen inbox, mail = …`) name the same thing. A name goes in a line wherever a node goes, and inside a selector wherever a role goes: `row in inbox first`.
- `fn name(a, b = 2) { … }` holds lines a test plays by calling it, `name(1)` (the parentheses always). Its parameters are its only variables, a test's aren't seen in it; one with a default can be left out of a call, after those without one. A function can call another, but not itself, through others or not.
- `return value` ends a function, giving its value; a bare `return` ends it giving none (`return` goes only in a `fn`, in a loop or block too). A call's value is taken by `let total = add(1, 2)`, as another call's argument, `add(add(1, 2), 3)`, or by `return add(1, 2)`: only there, because the runner plays calls itself. A call in math, a stage, a `find` field, an `expect` or a `wait for` is a problem in the file, and so is taking the value of a function that has no `return value`. A function whose `return` never plays (an empty loop) fails the `let` that takes its value.
- A name means one thing in a file: a function, a screen and an alias can't share one, a variable can't take one, and none can be one of the language's own words (`click`, `in`, `timeout`, …). Functions, screens and aliases can go anywhere in the file, before or after the tests that use them.

Tests in several files can share them. `import "helpers.slate"` takes in another file's functions, screens and aliases, and whatever it imports in turn. The path is read from the importing file's folder (`../lib/helpers.slate` works), and `${…}` is filled in there too. An imported file, wherever it is, takes the run variables of the test file being run: those of its slate.toml and `--var`. An imported file holds only `fn`, `screen`, `alias`, `import` and before and after blocks: no tests, no app block. Imports go at the top level, anywhere in the file:

```text
// tests/inbox.slate
import "../lib/mail.slate"

test "sending" {
  write_to("ann@example.com")
  tap inbox.compose
}
```

- `global.slate` beside the project's `slate.toml` (the nearest one above the test file) is imported by every `.slate` file in the project before its own imports: the screens, aliases and functions every test uses go there.
- A name still means one thing: one defined in two files is a problem, pointed at the import that brings the second in. A file imported twice, through two others or by a test file and the global file, is read once and is no problem.
- Files can't import in a circle (`a.slate → b.slate → a.slate`). A problem in an imported file is told at the `import` line, with the imported file's own line and column: `3:8: lib/mail.slate:5:3: …`.
- A step of an imported function reports its own file's line: `line 6 of lib/mail.slate` in `--format verbose`, and a `file` beside `line` in `ndjson` and `report.json`. Breakpoints set in an imported file stop there.
- `slate check` takes a file of definitions with no tests as fine: `✓ lib/mail.slate (no tests: a file others import, 2 functions)`.

One test file can drive two apps whose ids differ when an import picks each app's names by a variable. [`examples/both/counter.slate`](crates/slate/examples/both/counter.slate) imports `apps/${app}.slate`, and [`apps/hello.slate`](crates/slate/examples/both/apps/hello.slate) and [`apps/flutter.slate`](crates/slate/examples/both/apps/flutter.slate) alias the same names (`add`, `counter`, `field`, `toggle`, `rows`, …) to the hello example's nodes and the Flutter example's. The same four tests then run against the GPUI app and the Flutter app:

```sh
slate drive --steps crates/slate/examples/both/counter.slate \
  --var app=hello --size 1024x640 --out run/hello -- target/release/examples/hello
slate connect --simulator dev.slate.slateFlutterExample --device <udid> --as sim
slate drive --to sim --steps crates/slate/examples/both/counter.slate \
  --var app=flutter --out run/flutter
```

`slate check` and the editor read the file before `${app}` has a value, so they read it once with each file `apps/${app}.slate` can name (each `${…}` in an import's path stands for any name there), and a problem only one of them has says which: `with app=flutter: …`.

For the Flutter example in release, install it first with `scripts/ios-sim-release.sh --simulator <udid>` (Flutter builds no release apps for the simulator; `--project <dir>` or `--app <Runner.app>` converts another Flutter app), or `slate install <iPhone build> --device <udid>`, which converts it the same way; the same `connect` then reaches the release build, launched with a token.

Before and after blocks play lines around tests. A file has at most one of each kind, at the top level:

```text
before all {
  tap #sign-in
}

before each {
  tap #home
}

after each {
  shot "end"
}

after all {
  tap #sign-out
}
```

- `before each` plays before every test of the file, `after each` after it, even when the test failed (`shot "end"` above saves each test's last screen in its own folder). Both see the test as `test`: `test.name`, `test.file`, `test.tags`, and in `after each` how it ended, `test.status` (`"passed"`, `"failed"` or `"error"`).
- `before all` plays on an app before the first of the file's tests it plays, `after all` after the last. With `--parallel 2` each app plays them around its own share of the file's tests; with an app launched for each test, they play around every test.
- `global.slate`'s `before all` and `after all` play once on each app, around everything it plays.
- Blocks from `global.slate` and imported files play outside the file's own: the global file's first, then the imports', then the file's own before a test, and the other way round after it.
- Their steps are in the test's report, as `before each › tap #home`. A failed before block fails the test, and its lines don't play. A failed `before all` also fails the rest of the file's tests on that app without playing them (the global file's: the rest of the run there); `after all` still plays. A failed after block fails a test that passed, and is a warning on one that failed.
- A `let` at the top of `before all` (not one inside its `if` or `for`) is a value its file's tests and hooks read, as `id` or `${id}`, wherever in the file they are; `global.slate`'s are every file's. Each app has its own: they're set when the block plays on it, so with `--parallel` each app's tests read what its own `before all` made. A test or hook can't set one again (`let id = …` or `for id in …` is a problem in the file), and a function sees only its parameters. If the block fails, its values aren't set and the tests fail as above.

```text
before all {
  let user = shell json "./seed-user.sh"
}

test "the seeded user signs in" {
  type user.email into #email
  tap text "${user.name}"
  let signed = shell json "./last-login.sh ${user.id}"
  assume signed.ok == true
}

after all {
  let gone = shell text "./delete-user.sh ${user.id}"
}
```

- They need the app's server: an app that plays the steps itself can't play them.

A test's lines (and a function's) can sit in blocks:

| Block | Plays its lines |
| --- | --- |
| `for x in ["a", "b"] {`, `for x in list {` | Once for each item, `x` the item. |
| `for i in 1..5 {` | Once for each whole number from one to the other, both in; `5..1` counts down. |
| `for row in row in #inbox {`, `for row in find row in #inbox {` | Once for each node the selector matches, as `node(…)` gives it. |
| `retry 3 times {` | Again, up to 3 more times, until they pass. Each try that fails is a warning in the report. A step that couldn't play (the app is gone) isn't tried again. |
| `timeout 5s {` | Failing the test when they take longer: a step that ends past the time fails, the rest don't play, and a `wait for … within` in it waits no longer than the time left. A line ending `timeout 2s` is a block of that one line. |
| `on error {` | Only when a line of the block it's in (or the test) fails: then its lines play, and the test still fails, at the step that failed. A step of its own that fails is a warning. One to a block. |
| `precondition { check { … } setup { … } }` | `check`; only when it fails, `setup`, then `check` again, which must pass. Each on its own line. |
| `if … { } else if … { } else { }` | Those of the first branch whose condition holds, or the `else`'s when none does. Below. |
| `in window "Accounts" {` | In another of the app's windows, named by its title or its id from the tree's `windows`: their selectors, `expect`s, `wait for`s, shots, trees and compares are of that window, and keys go to it. A window that isn't open fails the first line with the windows that are. Only for a GPUI app ([windows](docs/protocol.md#windows)); on another the test is an error before anything plays. |

An `if` asks anything `expect` takes: a check on a node or a condition on values. Each `else if` and `else` goes on the line of the `}` before it, and the `else` comes last:

```
if #banner is visible within 2s {
  tap #close
} else if count(row in #inbox) > 20 {
  tap #mark-read
} else {
  shot "quiet"
}
```

- A check reads the tree once; one that doesn't hold just picks the next branch, and never fails the test. With `within 2s` it reads again until it holds or the time runs out (or the `timeout` block it's in does). A value read from a node that isn't there, such as `text(#banner)`, counts as not holding too. A condition that can't be worked out at all, comparing text with `>` say, fails the test as an error.
- A `let` in a branch is known only in that branch, since it may not play.
- They go in tests, functions and before and after blocks. An `after each` can shoot only the tests that failed: `if test.status == "failed" { shot "failed" }`, each part on its own line.
- `if` and `else` can't name a function, screen or alias.

The report shows where each step played from: `for who = "ann" › write_to(who) › tap inbox.compose`, `try 2/3 › expect #fresh`, `on error › shot "failed"`, and the branch an `if` took, `if #banner is visible › tap #close` or `else › shot "quiet"`. Calls and blocks are played by Slate over the app's server, as value lines are.

## Drive an app through its own server

An app with a built-in Slate server (a Flutter app with `slate_flutter`, on a phone or the Mac) is driven without launching it under `slate drive`. [`docs/protocol.md`](docs/protocol.md) is what the server speaks. `slate connect` starts the app with a fresh token, reaches its port and saves the connection under a name (`app` unless you pass `--as`):

```sh
slate connect --android com.example.app --as phone           # adb: am start with the token, then adb forward
slate connect --simulator com.example.app --as sim          # xcrun simctl launch, on a free Mac port
slate connect --ios com.example.app --udid <udid> --as dev   # xcrun devicectl launch, then iproxy
slate connect --mac --as mac -- target/release/my-app        # hidden under SLATE=1; --shown to show it
```

`slate connect` launches what's installed. `slate install` puts a build there first, in any format: an `.apk`, `.aab`, `.apks`, `.app`, `.ipa`, `.zip`, `.tar.gz` or `.dmg`, a path or an https URL. An iPhone build is converted for a simulator, and a Mac `.app`, or an archive of one, is unpacked and launched in place, as `slate connect --mac -- Demo.dmg` does too ([Build formats](docs/environments.md#build-formats)):

```sh
slate install app-release.aab --device emulator-5554         # bundletool build-apks, then install-apks
slate install Runner.ipa --device <udid>                     # a simulator: an iPhone build is converted first
slate install Demo.dmg --mac                                 # prints <app>/Contents/MacOS/<executable>
```

To reach an app that's serving already, such as a debug build that printed `slate: serving on 127.0.0.1:7528 with token …`, add `--attach --token <token>` (and `--port` for a Mac app). On a simulator slate finds the app's port itself: it asks each of 7528-7537, where an app with no `SLATE_PORT` serves, and keeps the one that takes the token, so apps serving on several simulators at once don't get mixed up. Then:

```sh
slate tree --to phone                                   # the tree as JSON; --out to save it
slate tree --to phone --select 'listitem in #inbox'     # the nodes a selector picks, with their refs
slate act --to phone '{"press": {"select": "button \"Send\""}}'
slate act --to phone '{"set_text": {"node": "name", "text": "Ada"}}'
slate shot --to phone --out now.png                     # scaled to points
slate drive --to phone --steps login.json --out shots   # the same steps files, minus --size and the app
slate disconnect --as phone                             # drops the forward and stops the app; --keep-app leaves it
```

`slate drive --to` checks first that the server does every step in the file (`GET /info` lists them) and plays none if it doesn't. Selectors never go to the server: slate reads the tree, picks the node and sends its `ref`, and an `until` with a selector watches the tree change until one matches. A node a step waits for on the server, a scroll's `until` or a choose's `option`, has to be given by id or by role and label. Connections live in `~/.slate/connections` (or `$SLATE_HOME/connections`), readable only by you, since each holds its app's token.

### Touches the OS sends

On a connection made with `slate connect --android`, `--simulator` or `--ios`, slate can also touch the phone the way a finger does, from the Mac and never from inside the app: on Android through one small injector slate starts on the device for the run (with `adb shell input` when it can't start), with [idb](https://fbidb.io)'s `idb_companion` on the iOS simulator ([below](#the-simulators-companion)), and through CoreDevice's HID service on a real iPhone ([below](#a-real-iphone)). idb isn't part of Xcode; install it with `brew install facebook/fb/idb-companion && pipx install fb-idb`, and slate says so when it can't run it. None of them moves the Mac's cursor or takes its keyboard. That reaches what the app's server can't: a permission prompt, a system dialog, the keyboard, a native view, and the Back and Home buttons.

- A step asks for it with `like a finger` (`"os": true`), or is `back` or `home`. Played any other way (a Mac app, `slate drive` without `--to`), such a step is an error before anything plays.
- A gesture the app doesn't do at all (it isn't in `GET /info`'s `act`) goes to the OS when the connection has OS touches, and so does one the app turns down without running it: `501 unsupported`, `422 no_action` or `422 out_of_view`. A gesture the app may have run part of (`failed`, `disabled`, no answer) is never sent again. A tap, long press, drag and a scroll by `dx` or `dy` can go to the OS; a right click, modifier keys and a scroll by ticks, to an edge or until a node shows can't.
- A node is found in the app's tree as it is when the step plays, and touched in its middle (or where `at` says): `(window.x + x) * window.scale` device pixels across and `(window.y + y) * window.scale` down on Android, `window.x + x` and `window.y + y` points on iOS, the window being `GET /tree`'s. A place outside the window or off the screen fails, without touching anything.
- A long press is a swipe that doesn't move, for its `duration`. A scroll swipes from its place (the window's middle without one) the other way by `dx` and `dy` points over 500 ms, kept on the screen, so a list can coast a little past it.
- On iOS, `back` is an edge swipe from the left side, at half the height, to 60% of the width over 300 ms. It pops a navigation stack, as it does under a finger, and does nothing else; wait for a page to finish sliding in before swiping it away. `home` presses the Home button. The simulator is taken to be upright; an iPhone is touched as it's turned.

#### The simulator's companion

slate talks to the simulator's `idb_companion` itself, over gRPC on the companion's socket, and keeps one connection for the whole run: every tap, swipe, key, Home, screen size and read of the OS's screen goes over it. A tap costs about 90 ms, most of it the companion's own, where `idb ui tap` costs about 225 ms ([docs/os-taps-speed.md](docs/os-taps-speed.md)).

- When idb already runs a companion for the simulator (idb's own list, `/tmp/idb/state`, names its socket) and it answers, slate uses it and leaves it running. Otherwise slate starts one at the run's first touch, on a socket in `/tmp/slate-idb`, lists it in [`slate procs`](#what-slate-leaves-running-slate-procs) and stops it when the run ends. Starting one takes about 150 ms.
- When the connection drops, because the companion stopped or crashed, slate connects again once, starting a new companion when the old one is gone, and says so on stderr: `slate: the connection to idb_companion dropped (…); connected again`. A read is asked again. A gesture is sent again only when it never reached the companion; one that broke while it was being sent may have run, so its step fails instead of tapping twice.
- When no companion can be started or reached, slate says so on stderr and touches the simulator through the `idb ui` command for the rest of the run, a process a touch. `SLATE_IDB=cli` asks for that from the start.

#### A real iPhone

On an iPhone with iOS 27 or later, slate sends touches through CoreDevice's HID service, the way Xcode's own device tools reach the phone: nothing is installed on the phone for it and nothing extra is signed. A small Python worker does it, run with [uv](https://docs.astral.sh/uv/) and [pymobiledevice3](https://github.com/doronz88/pymobiledevice3) (pinned), and it starts at the first touch a connection makes. It opens a tunnel to the phone and a touch session once, so after the first touch, which takes a few seconds (longer the very first time, while uv fetches Python 3.13 and pymobiledevice3), each touch costs a round trip. The worker is kept warm between runs, so the next `slate drive` finds it ready; it stops after 10 minutes unused.

- Install uv (`brew install uv`) and iproxy (`brew install libimobiledevice`, which `slate connect --ios` needs anyway).
- On the phone: Developer Mode on, this Mac trusted, and the phone unlocked. Turn Auto-Lock off (Settings › Display & Brightness › Auto-Lock › Never) while slate drives it: slate can't type a passcode, and a touch on a dark screen only wakes it.
- A touch on a locked phone, or one whose screen is off, fails and says so, from iOS 27.2: iOS would drop it or give it to the lock screen, and the app, suspended, would stop answering. Buttons still go, so `home` works on a locked phone.
- slate mounts the developer disk image first (`xcrun devicectl device info ddiServices --auto-mount-ddis`), since it goes away when the phone restarts.
- Places are points on the screen as it's turned now, which slate turns upright and scales to the touchscreen's 0..65535.
- `home` presses the Home button through the HID service.
- A phone from iOS 17 to 26, whose HID service doesn't take touches from the Mac, is touched through [WebDriverAgent](https://github.com/appium/WebDriverAgent), an XCUITest runner on the phone, reached through the same tunnel (no Wi-Fi, no port forwarding). The first time, slate fetches its source (a pinned release) into `~/.slate/iphone/wda/src` and builds it for the phone with `xcodebuild`, which takes a few minutes; Xcode signs it with your Apple team, the one your Mac's Apple Development certificate is for, or the one `SLATE_IOS_TEAM` names when it has several. After that the worker starts it with each new worker, about 15 s. Places are points of the screen as it's turned, `home` goes to the home screen, `tap os` reads the screen through WebDriverAgent (a few seconds a read), and a locked phone is said from any iOS. A phone below iOS 17 is refused before anything starts, with its version: the tunnel needs iOS 17.
- `tap os` reads the screen of the app in front through the phone's accessibility daemon (`remoteAXService`): about 0.2 s a read, and 1 to 2 s for the first, which opens the session. The worker closes it after 30 s without a read. Items inside a home-screen widget come with places on the screen: the phone gives them only inside their widget, so Slate places each widget on the home screen's grid of icons from the icons around it, widget sizes and reading order. It takes the cells as filled in reading order, as iOS fills them, so a widget after an empty cell, or after a widget with nothing to read, gets placed too early and its items' places are off. Widgets it can't place (a page with fewer than two columns of icons, icons off the grid) have their items left out, and so do widgets in the Today view and on the lock screen.
- A debug or profile Flutter build asks, at its first launch after it's installed, to find devices on the local network (for Flutter's tools), and until someone answers, that prompt takes every touch. slate can't see it in the app's tree, so the steps fail as if the touches went nowhere. Answer it once on the phone, or drive a release build, which `slate connect --ios` launches with a token and which never asks.
- When the worker fails, the step says why, with the end of its log, `~/.slate/connections/logs/iphone-hid-<udid>.log`. The next touch starts a new one.

#### Tapping what the OS draws, by its label

A permission prompt, a system alert or a share sheet is drawn by the OS, over the app, and the app's tree never has it. `tap os "Allow"` (`{"tap_os": "Allow"}`) finds it on the OS's own screen by its label and taps its middle:

```
test "allows notifications" @phone {
  tap #ask
  tap os "Allow" within 10s
  wait for text(#permission) == "Permission: granted"
}
```

- Slate reads what the OS shows: `uiautomator dump` on Android (each node's `text` and `content-desc`, bounds in pixels), the companion's accessibility read on the simulator, what `idb ui describe-all --json` prints (each element's `AXLabel`, frame in points), and on a real iPhone the phone's accessibility daemon from iOS 27, or WebDriverAgent's read of the screen below it ([above](#a-real-iphone)).
- The label matches whole, in any case, with runs of spaces as one and `’` as `'`: `"allow"` finds `ALLOW`, and `"Allow"` never finds `Don't Allow`.
- It looks again every 100 ms until the label shows, for up to `within` (10 s by default). Once it shows, slate waits 1 s for the prompt to finish sliding in and reads the screen again before it taps, since a tap on a prompt still moving can miss it.
- When the label doesn't show in time, the test fails and says what the OS shows instead: `the OS showed nothing labelled "Allow" within 10s; it shows "Deny", "ALLOW"…`.
- The OS asks for a permission once. To be asked again, install the app afresh (on Android, the simulator or a real iPhone), or revoke it on Android: `adb shell pm revoke <package> android.permission.CAMERA`.

`packages/slate_flutter/example/os-dialog.slate` taps the example's "Ask permission" button and the prompt's Allow: for notifications on iOS and from Android 13, and for the camera on Android before 13, which shows no notification prompt.

#### What slate leaves running: `slate procs`

Slate keeps a list of every process it starts for these touches: each `adb` and `idb` it runs, the `idb_companion` it starts for a simulator, and the one idb starts for a simulator when slate runs `idb`, which slate finds by its `--udid` and lists too. On Android it also lists the injector it starts on the device, which has no pid on the Mac: stopping it removes its `adb forward` and ends it on the device with `adb shell pkill`. The list is `procs.json` in `$SLATE_HOME` (`~/.slate` by default). Each entry has the pid, when the process started, its command, its device, the slate that started it and whether it's kept warm. Two slates running at once share the list through a lock.

- Each process slate starts gets its own process group, and its output goes to a file rather than to slate's. So `slate drive … | tail` ends when slate does, even while a companion is still running.
- When a run ends, when it's stopped with Ctrl-C, SIGTERM or SIGHUP, or when slate panics, slate stops what that run started. It sends TERM to the process's group, then KILL to anything still running after 2 s. A companion is also dropped from idb's own list (`idb disconnect <udid>`), so the next idb call starts a fresh one.
- A slate killed with `kill -9` can't clean up after itself. The next slate command, whatever it is, stops what a slate that's gone left behind and says so on stderr:

  ```text
  slate: stopped /opt/homebrew/bin/idb_companion --udid 10C58C88-… (pid 53597): the slate that started it (pid 53447) is gone
  ```

- A pid is only signalled when the process holding it started when the entry says. A pid the OS has since handed to another program is never killed; its entry is just dropped.
- A process kept warm between runs isn't stopped when its run ends. It stops once it has gone unused for its idle time (10 minutes by default), once its device is gone, or with `slate procs --clean`. Today that's the iPhone's HID worker, which `slate procs` lists as kept warm.
- On an iPhone below iOS 27, the worker runs WebDriverAgent with `xcodebuild`, in a process group of its own. `slate procs` lists that `xcodebuild` too, with `with <worker pid>` under KEPT. It stops with its worker: when the worker stops, on `slate procs --clean`, and at the next slate command when the worker was killed outright (`kill -9`) and left it running.
- A kept-warm process runs on its own, outside the terminal that ran `slate`. A terminal that stops what's left running outside it (some terminals do this for an agent's tab, a couple of minutes on) stops it too. Then the next touch starts a new one, which costs the first touch's few seconds again, and the next `slate` command drops the old entry from the list without a word.

`slate procs` prints the list; `--json` prints the entries with `running` and `owner_running` added. `slate procs --clean` stops everything on the list, whoever started it:

```text
$ slate procs
PID    UP  DEVICE                                          STARTED BY                     KEPT  COMMAND
54487  4s  simulator 10C58C88-F29D-4B4B-9160-338B32728665  slate 54414 (running) via idb  no    /opt/homebrew/bin/idb_companion --udid 10C58C88-… --grpc-domain…
$ slate procs --clean
stopped /opt/homebrew/bin/idb_companion --udid 10C58C88-… --grpc-domain… (pid 54487)
```

### Screenshot baselines

A `compare` step checks what the app draws against a picture saved earlier. It takes the app's server: `--to`, slate.toml's app run as instances, or an app launched after `--` that serves.

```json
[
  { "compare": "home" },
  { "compare": { "name": "profile-card", "node": "profile", "tolerance": 12, "allow_percent": 0.5,
                 "mask": ["clock", { "select": "image" }] } }
]
```

| Field | Default | What it does |
| --- | --- | --- |
| `name` | required | Names the baseline and the shot. `{"compare": "home"}` is short for this alone. |
| `node` | the window | Compares only this node's frame. It has to be in the window's view. |
| `tolerance` | `8` | How far a pixel's red, green, blue or alpha may be from the baseline's, of 255, before it counts as different. |
| `allow_percent` | `0` | How many of the pixels, in percent, may be different. |
| `mask` | none | Nodes left out, such as a clock or an avatar: every node each one matches. |

Baselines are kept beside the steps file, one folder for each kind of app, as `baselines/<framework>-<platform>/<name>.png` (`baselines/flutter-ios/home.png`). Pictures are in points, so a device with another window size fails with both sizes.

A step fails when there's no baseline yet, the size differs or too many pixels differ. The run folder then holds `<name>.png` and, when there is a baseline, `<name>-baseline.png` and `<name>-diff.png` (different pixels in red, masked ones in blue); the HTML report shows them under the step. To accept the new pictures, run again with `--update-baselines`: it writes the missing ones and replaces those that don't match, and leaves matching ones as they are.

## Run reports

```sh
slate drive --to phone --steps login.json checkout.json --out run --record
```

```text
✓ login (1.52s)
✗ checkout (4.10s)
    checkout.json:7, step 4 (until "Paid"):
      no node "Paid" after 5000ms (timeout)
    saved captures/checkout-failure.png
    saved captures/checkout.mp4
1 passed, 1 failed in 5.62s · report: run/report.html
```

Each steps file is a test, named after the file (`login-2` when two share a name). A test stops at its first failing step and the rest are skipped. `--out` is the run folder: with one test the steps save into it, with several each test saves into `<out>/<test>/`. Every run also writes:

| File | What it holds |
| --- | --- |
| `report.html` | The run on one page, nothing to load: tabs for each status with their counts, a search box (`/` to focus it), and each test's steps with their time, the line they start on, expected and actual for a failure, and the shots and video inline. In a test that checks a state, each step's [state changes](docs/visible-state.md#the-run-report) with the node before and after. |
| `report.json` | The same run as JSON: each test's status, time, steps, problem and the files it saved, by path from the run folder. |
| `junit.xml` | A test suite for each steps file, for CI. A failure is `<failure>`, an infrastructure error `<error>`; saved files are listed in `system-out` as `[[ATTACHMENT\|path]]`. |
| `captures/` | The shots and recordings slate takes by itself. |

`--format` picks what goes to stdout: `text` (the default, above), `verbose` (each step as it plays, with its time and line), `json` (the whole run at the end), `ndjson` (an event per line as it happens: `run`, `test`, `step`, `test_end`, `run_end`) or `junit`.

A step fails or the run has an error, and they're counted apart. A failure is the app not being as the test said: no node, a timeout, a node that's disabled, out of view or ambiguous, a check that didn't hold. An error is slate not getting to test: the app didn't launch or stopped answering, the server doesn't do a step, a file couldn't be written. When an `expect`, or an `until` with a condition, misses, the report shows the check as expected and what the step saw as actual. Any other failure that says `expected X, got Y` (or `but got`, `but was`, `found`) is shown the same way.

| Exit code | When |
| --- | --- |
| `0` | Every test passed. |
| `1` | A test failed. |
| `2` | A steps file, or the command line, doesn't read. |
| `3` | slate couldn't launch, connect to or keep reaching the app; any error in a test. |
| `4` | The options, slate.toml or a saved connection aren't right, such as `--video mp4` without ffmpeg or a variable with no value. |

slate also captures the app itself, through its server: one it reaches with `--to`, slate.toml's app run as instances, or an app it launches after `--` that serves. `slate::attach` serves in a debug build, and in a release build launched with a token, which `slate drive --` always passes. An app built with an older slate doesn't serve, so it plays the steps itself, and its test has no step times, failure shot or recording (the report says so, and a recording or compare step is an error):

| Option | Default | What it does |
| --- | --- | --- |
| `--shots <when>` | `failure` | `failure` shoots the app when a test fails, as `captures/<test>-failure.png`; `every` shoots it at the end of every test (`<test>-end.png`); `never`. |
| `--record` | off | Records each test as `captures/<test>.gif` or `.mp4`. |
| `--video <kind>` | `auto` | `mp4` (needs `ffmpeg` on the PATH), `gif`, or `auto`: MP4 when ffmpeg is there, else GIF. |

A steps file can record part of a test itself, with two steps slate plays rather than the app:

```json
[
  { "record": "typing" },
  { "type": "Hello" },
  { "stop_record": "typing" }
]
```

`{"record": "typing"}` starts a recording saved as `<name>.gif` or `.mp4` next to the test's shots (`{"record": {"name": "typing", "format": "gif"}}` picks the kind), and `{"stop_record": "typing"}` stops it. One left running stops at the end of the test. `{"settle": false}` stops the wait for idle after each step that acts, and `{"settle": true}` starts it again ([settle after every step](#settle-after-every-step)). `{"in_window": {"window": "Accounts", "steps": […]}}` plays its steps in another of the app's windows, as a `.slate` file's `in window "Accounts" { … }` does. Recordings are made from the shots the app's server draws, about ten a second, so they show what the app drew, not the device's screen. GIFs are scaled to points and at most 800 wide.

`slate check` reads steps files and `.slate` files without an app, every `.json` and `.slate` in a folder given, and says what's wrong with each and on which line. It also notes a selector in a step that waits on the server (`until`, a choose's `option`), which a server can't take. `--json` says each file's tests, steps, notes or problem as one JSON object. It exits 2 when a file doesn't read:

```sh
slate check tests/
```

`slate env check` checks [test environments](docs/environments.md) with no device: every `[env.<name>]` in the nearest `slate.toml`, or in each file given, with the `slate.local.toml` beside it merged. It says an unknown key, permission name or state, a `fresh-install` the environment can't have, a `build` path that isn't there, and a build URL that isn't https or doesn't answer a `HEAD` request (one with a cached copy only warns). Nothing is downloaded. It exits 2 on any problem:

```bash
slate env check
slate env check slate.toml apps/shop/slate.toml
```

## Rerun as you save

```sh
slate drive --watch --to phone --steps tests/*.slate --out run
```

`--watch` runs the tests, then runs them again each time you save a file the run read: a test file, a file it imports, `global.slate`, `slate.toml` or `slate.local.toml`. One save is one run. A save made while the tests play runs them again after. A file that doesn't read says why and `slate` waits for the next save. Stop it with ctrl-c.

The app stays up between runs: with `--to` it's the one you connected to, and slate.toml's app keeps running even without `reuse = true` (without it, the app is quit when you stop the watch; `--fresh` launches it for every run). So each run finds the app as the last one left it, and a test has to get to where it starts. On an app kept this way `--wait` applies to the first run only. An app launched after `--` is still launched for each test.

`--failed` runs only the tests that `<out>/report.json` says failed, or couldn't be played, in the last run into that `--out`, each [row of data](#one-test-per-row-of-data) by its name:

```sh
slate drive --to phone --steps tests/*.slate --out run            # two fail
slate drive --to phone --steps tests/*.slate --out run --failed   # plays those two
```

The report then lists only the tests just run, so the next `--failed` plays the ones still failing, and runs nothing once none do. It takes that run's `--seed`, so rows named from made-up data keep their names. With `--watch`, every save plays what's still failing, and everything again once none fail.

## Debug a test

`--break-at file:line` pauses before the steps on that line, in a test or in a function it calls; give it again for more breakpoints. It needs an app with a server (`--to`, slate.toml's app, or an app that serves after `--`), plays one test at a time, and tells stdout as `--format ndjson`, which is what an editor reads:

```sh
slate drive --steps inbox.slate --out run --to phone --break-at inbox.slate:12
```

```json
{"event":"paused","reason":"breakpoint","test":"sends mail","file":"inbox.slate","line":12,"step":"tap inbox.compose","resolved":[{"name":"inbox.compose","kind":"field","line":3,"selector":"…"}]}
```

While it's paused, write one command a line to its stdin:

| Command | What happens |
| --- | --- |
| `resume` | It runs to the next breakpoint. |
| `step` | It plays the line and pauses before the next one that plays, inside a function or a block too (`"reason":"step"`). |
| `stop` | It plays nothing more. That test and the ones after it are `skipped`, and the run exits 0 unless something had failed. |

Anything else gets `{"event":"error","message":…}` and it stays paused. Closing stdin stops the run. Time spent paused doesn't count against a test's time or a `timeout` block.

Every step also says what its names stood for: the functions it was called through and the screens, fields and aliases it wrote, each with the line that defines it. It's `resolved` in `ndjson` and `report.json`, and `--format verbose` prints it under the step:

```text
  ✓ 3. open_mail("Lunch?") › tap inbox.compose (41ms)  line 9
      open_mail → function (line 8)
      inbox.compose → field (line 3): …
```

## Point at a control and get its selector

`slate pick` launches a GPUI app shown, with an overlay over its window. The overlay outlines the node under the pointer and says the selector a test would use for it, its role and label, whether the selector picks it by itself, and its states. A click copies the selector to the clipboard instead of reaching the app, prints it as `slate: picked <selector>`, and the overlay says `Copied <selector>` until the pointer leaves the node. An option-click reaches the app, so you can get to another screen. Quit the app to stop.

```sh
cargo build --example hello -p slate
slate pick -- target/debug/examples/hello
```

```text
#clicker
Button "Clicked 0 times" · unique
enabled
Click copies the selector · ⌥-click uses the app
```

The selector is the node's `#id` when no other node has it. Without one, it's the shortest of `role "Label"`, then `role`, alone or `in #id` of a node around it, that picks only the node. When none does, it adds `nth`, and the overlay says it isn't unique: another node like it coming or going changes which one it picks. `slate doctor ids` names nodes the same way. The states are enabled or disabled, focused, and each of selected, checked, expanded, busy, invalid and current the node reports (`not checked`), then its value.

The app has to call the slate crate and serve: a debug build, or a release build given `SLATE_TOKEN`. While it runs it's connected as `app` (`--as` to name it otherwise), so `slate tree`, `act` and `shot` reach it. The tree adds the overlay's nodes (`#slate-pick-outline`, labeled with the selector, and `#slate-pick-selector`, `-about`, `-states` and `-hint`), and a shot shows the overlay as you see it. A click Slate plays (`slate act '{"click": …}'`) picks as a person's does; `scripts/prove-pick.sh` proves it on hello that way. `--size` sets the window size. The overlay is a window of its own, so the app counts one window more while you pick.

### Pick on a phone

`slate pick --to <name>` picks on a `slate_flutter` app that's already [connected](#drive-an-app-through-its-own-server), such as one on a simulator: `slate connect --simulator <bundle> --device <udid> --as phone`, then `slate pick --to phone`. The app puts the overlay over itself and sends each touch to `slate`, which names the node the same way and says what the overlay shows. A touch outlines the node and shows its selector; lifting the finger prints the selector and copies it to the Mac's clipboard. Touches stop at the overlay, so the app doesn't see them, until you turn Use app on in the overlay's card. Done in the card, or Enter in the terminal, stops it and takes the overlay down. The app needs this `slate_flutter` (`GET /info` says `"overlay": true`) and an `Overlay` in its widgets, which a `MaterialApp`, `CupertinoApp` or `WidgetsApp` has.

## Record a test by using the app

`slate record <file.slate> -- <app>` launches a GPUI app shown, with [the pick overlay](#point-at-a-control-and-get-its-selector), and writes what you do in its window as a test in that file. Each step becomes a line that names the node it was on with the selector `slate pick` shows, and a point in the window only where no node is. An option-click on a node doesn't reach the app: it adds a check on what the node shows or its state. The overlay says the last line recorded, the command prints each line as `slate: recorded <line>` once it's done, and the file is rewritten as each line comes, so it holds the test so far while you work. Quit the app, or close its window, to stop.

```sh
cargo build --example hello -p slate --features render
slate record tests/hello.slate --size 800x500 -- target/debug/examples/hello
```

```text
app {
  run "../target/debug/examples/hello"
  size 800x500
}

test "recorded" {
  wait for #clicker
  click #clicker
  click #message
  type "Recorded by Slate"
  click #row-3
  press j
  scroll #rows by 0, 120
  drag #chip to #bin-b
  click #remember
  expect #remember is checked
  expect #clicker shows "Clicked 1 times"
}
```

| You do | It writes |
| --- | --- |
| A click, double or triple click, right or middle click, with keys held | `click #send`, `double click #pad`, `right click #row-3 with shift`. On a slider or scroll bar, how far along it: `click #volume at 30%`; on a node that's no control, far from its middle, where in it: `click #card at 10%, 90%`; where no node is, `click at 500, 300` |
| Typing while a text field has the keyboard | `type "…"`, one line for a run of typing. Backspace takes back the last character of the run |
| Any other key | `press enter`, `press cmd-k`; keys pressed one after another share a line: `press j j` |
| The wheel or a trackpad over a scroll area | `scroll #rows by 0, 120` (points; positive scrolls down the page, right), or `scroll #rows down 2` for wheel ticks, for the nearest area around the pointer that scrolls or holds rows. Scrolling on over the same area adds to the line |
| A drag of more than 4 points with the left button | `drag #chip to #bin-b`, or `drag #chip by 0, -34` when it ends on the node it started on, or on one inside or around it |
| An option-click on a node | `expect #remember is checked` (or `is not`) for a node that's checked, selected or expanded; `is disabled`; for a text field, `shows "…"` with its text or `is empty`; `number(#volume) == 30` for a value that's a number; else `shows` with its value or label, or `is visible` for a node with neither |

The test starts with `wait for` the first node it acts on (`wait for idle` when that's a point), and has no `wait 300ms` lines: every step that acts already settles, waiting until the app is idle ([settle after every step](#settle-after-every-step)), and a check waits for what it checks. A new file gets an `app` block that runs the app as you launched it, its path read from the file's folder, and the `--size` you gave. A file that's there keeps what it has, and the test goes at its end: `--test "sign in"` names it (`recorded` when you don't, `recorded 2` when the file has that). Lone modifier keys and `cmd-q` aren't recorded.

### Record on a phone

`slate record <file.slate> --to <name>` records on a connected `slate_flutter` app, through [the same overlay](#pick-on-a-phone). Touches go on to the app; the overlay's card says the last line recorded and has Check and Done. The file starts with a note on how to play it, `slate drive --to <name> --steps <file>`, since a phone app isn't launched from an `app` block.

| You do | It writes |
| --- | --- |
| A tap | `tap #add`; `tap #card like a finger` on a node that doesn't take a press, which plays as a touch from the OS |
| A touch held half a second or more | `long press #hold`, or `long press #card like a finger` |
| A finger moved more than 4 points | `drag #chip to #bin-b`, or `drag #chip by 0, -34` |
| Typing into a text field | `type "Ada" into #name`, one line for a run of typing; deleting what the run typed takes it back. Any other change to the text, such as a paste or a correction, is `set #name to "…"` |
| Check, then a touch on a node | The same `expect` lines an option-click makes on a Mac. The app doesn't get that touch |

Only the first finger down is followed. Done, or Enter in the terminal, stops it; so does the app going away for 5 s.

```sh
slate connect --simulator dev.slate.slateFlutterExample --device <udid> --as phone
slate record tests/count.slate --to phone
slate drive --to phone --steps tests/count.slate --out run
```

`scripts/prove-flutter-record.sh` picks and records on the `slate_flutter` example on a simulator that way, with touches from the simulator's OS, and replays the recording.

### Replay it

Replay it hidden as any `.slate` file: `slate drive --steps tests/hello.slate --out run`. It records what Slate plays into the window as it does a person's input, so `slate act` drives a recording too, and the app is connected as `app` (`--as`) while it runs, as under `slate pick`. `scripts/prove-record.sh` records a session on hello that way and replays it.

## Check an app's ids

`slate doctor ids` reports accessibility ids that two nodes on one screen share, and controls with no id (buttons, fields, switches and anything else that takes a press or a value). Hidden nodes aren't checked. It reads the screen a connected app shows, or plays tests and checks the screen as each starts and after each step:

```sh
slate doctor ids --to phone
slate doctor ids --to phone --steps tests/*.slate --skip ids.skip
```

```text
duplicate id #row: 2 nodes (ListItem "Lunch?", ListItem "Invoice"), after inbox.slate:12 tap #refresh
no id: Button "Send" in #toolbar, at the start of sends mail
1 duplicate id, 1 control with no id (8 screens checked)
```

A finding on several screens is told once, with the first. The skip file is one selector a line, `//` before a comment, and what they pick isn't checked. `--json` prints `{"screens", "unread", "duplicates", "missing", "skipped"}`. With `--steps`, the run itself is told on stderr, and its reports are thrown away unless `--out` names a folder; `--tags`, `--exclude-tags`, `-t`, `--var`, `--config` and `-- app` work as for `slate drive`. It exits 1 when it finds anything, else as the run did.

## Check an app's accessibility

`slate doctor accessibility` (or `a11y`) reports what a person using VoiceOver or a keyboard runs into: controls with no label, controls Tab can't reach, Tab going against the reading order, text under WCAG AA contrast and targets under 24x24 points. It presses Tab through the window and reads a shot of it. It takes the same flags as `slate doctor ids`, and a skip file line can name the one check it skips, `contrast: Label "Optional"`. It exits 1 when it finds anything, else as the run did:

```sh
slate doctor accessibility --to app
slate doctor a11y --to app --steps tests/*.slate --skip a11y.skip --json
```

A `check accessibility` step runs the same checks on the screen a test is at and fails the test on findings. [Accessibility checks](docs/accessibility-checks.md) says what each check counts, how to skip a node, the JSON and the limits.

## A project file, app instances and parallel runs

A `slate.toml` holds what a run of a project needs, so the command line doesn't have to:

```toml
[app]
path = "target/debug/my-app"   # read from this file's folder; a bare name is looked up on the PATH; an https URL is fetched (docs/environments.md, "A build from a URL")
args = ["--data", "${data}"]
size = "1280x820"
port = 7600                    # the first port to try; the next free one when it's taken
reuse = true                   # keep the app running after a run, and reuse it while it answers
shown = false                  # hidden under SLATE=1 unless true
env = { MODE = "test" }
time = 2026-03-14T09:26:00     # the time and look; each left as the device has it when left out
zone = "Europe/Berlin"
appearance = "dark"
accent = "#1e88e5"
text_size = 1.5
locale = "de-DE"

[timeouts]                     # milliseconds
launch = 30000                 # for the app's server to answer once launched
wait = 1000                    # from launching to the first step
test = 30000                   # for each test of an app launched after --
settle = 2000                  # for the app to be idle after a step that acts

[seed]
dir = "fixtures/data"          # copied into the instance's own data folder, ${data}
copy = "each"                  # before each launch, or "once": the first time only
# instance = "hello-1f2e3d4c5b-0" # instead of dir: seed from a golden instance

[run]
shots = "failure"              # failure, every or never
record = false
video = "auto"                 # auto, gif or mp4
parallel = 2                   # at most 10
settle = true                  # wait for the app to be idle after each step that acts

[vars.user]
description = "The test account"
default = "ada"

[vars.password]
description = "The test account's password"
secret = true                  # never printed: shown as ***
env = "TEST_PASSWORD"          # the environment variable that fills it (SLATE_VAR_PASSWORD when left out)
```

Each person keeps their own values in `slate.local.toml` beside the project file (or in the current folder when there's none), and keeps it out of git: slate warns when git doesn't ignore it. It only gives values to variables slate.toml declares:

```toml
[vars]
user = "morgan"
password = "hunter2"
```

Each setting comes from the first of: the command's flag, a `.slate` file's [`app` block](#write-tests-in-slate-files), the project file (`--config`, or the nearest `slate.toml` in the current folder or above), and a `slate.toml` in a test file's own folder. A variable's value comes from the first of `--var name=value`, `slate.local.toml`, its environment variable (`SLATE_VAR_<NAME>`, or the one its `env` names), then a file's `default`. `slate config [tests…]` prints every setting and where it came from, secrets as `***`.

Steps files, `.slate` files and the app's arguments and environment take `${name}`, a variable (`$$` is a `$`). The app's own also take `${data}` (the instance's data folder, also in `$SLATE_DATA`), `${port}` and `${slot}`. In a `.slate` file's tests, functions and hooks, a `${…}` that names no variable is a [value of the test's](#values-in-text-selectors-and-commands), filled in as its line plays. A secret's value is swapped for `***` in everything slate prints and saves in the reports, wherever it shows up.

`slate drive` without `--to` or an app after `--` runs slate.toml's app as instances and drives each through its server (`SLATE_TOKEN` and `SLATE_PORT`, as `slate connect --mac` does). An app after `--` is launched for each test with a token and port too, and driven through its server when it serves; a build that doesn't serve plays the steps itself, as before.

```sh
slate drive --steps tests/*.json --out run --parallel 4 --var password=hunter2
```

`--parallel N` launches N hidden instances (at most 10), shares the tests out from one queue, a test to an instance at a time, and tells them as one run with one report; with an app after `--` it launches N at once. Each instance is leased while a run drives it, so two runs at once never share one: the second launches its own. An instance launched for one run is quit when it ends, and when slate itself is killed a watcher it started quits it. With `reuse = true` instances are kept and the next run reuses the ones that still answer, only when they were launched the same way: the same app, arguments, environment, size, shown or hidden, time and look settings and seed. A run with other settings says which differ (`size was 800x600, now 1024x768`) and launches a fresh one; `--fresh` launches new ones anyway. An instance whose process outlives SIGKILL is marked stuck and never reused. Instances, their logs and data folders live in `~/.slate/instances` (or `$SLATE_HOME/instances`).

```sh
slate up --count 4     # launch (or reuse) 4 instances and keep them for the runs to come
slate health           # does each instance answer? exits 3 when one doesn't; --to NAME checks a connection
slate cleanup          # quit the instances slate launched that no run is using, and app processes it launched that lost their record; --all too, --data their data folders
```

On a Mac's APFS disk a seed is cloned copy-on-write: a large one is ready almost at once and takes no more space until the app changes it. Across volumes, on other disks and on other systems it's copied.

#### Seed from a golden instance

Set up an app's data once by hand (sign in, make the records your tests need), and seed other instances from it:

1. `slate up` launches an instance and prints its id. Set the app up, then quit it: `slate cleanup` quits the instances no run is using and keeps their data.
2. Put that id in place of `dir`:

```toml
[seed]
instance = "hello-1f2e3d4c5b-0" # the id slate up printed
copy = "each"
```

Slate refuses while the golden instance runs, as its data may be half written, and refuses to seed an instance from itself. `slate cleanup --data` removes the golden data too. Launching the golden instance again with the settings it was made with seeds it again, if they had a `[seed]` with `copy = "each"`.

### The time and look a run sets

A run can fix the app's clock and choose its look. Set each in `slate.toml`'s `[app]`, in a `.slate` file's `app` block, or with a flag of `slate shoot`, `slate drive`, `slate up` or `slate connect`; each setting on its own comes from the first of the flag, the block and the file.

| Key | Flag | Value |
| --- | --- | --- |
| `time` | `--time` | A date and time without an offset: `2026-03-14T09:26`, or with seconds |
| `zone` | `--zone` | A time zone: `Europe/Berlin`, `UTC` |
| `appearance` | `--appearance` | `light` or `dark` |
| `accent` | `--accent` | A colour, `#rrggbb` |
| `text_size` | `--text-size` | A scale from 0.5 to 3 |
| `locale` | `--locale` | A language tag: `de-DE`, `fr`, `ar-EG` |

`slate check` and the language server refuse a wrong value, and `slate config` prints each setting and where it came from. Slate launches the app with what's set as `SLATE_TIME`, `SLATE_ZONE`, `SLATE_APPEARANCE`, `SLATE_ACCENT`, `SLATE_TEXT_SIZE` and `SLATE_LOCALE`: in the environment (with `TZ` for the zone) on a Mac, an iOS simulator and an iPhone, and as activity extras on Android. `slate connect` reads them from the nearest `slate.toml`, or the one `--config` names, and takes no flag for them when it attaches to an app already running. An instance launched with one look is only reused by a run that asks for the same one.

A GPUI app takes them through the `slate` crate. It reads the time from `slate::clock::now()` in place of `SystemTime::now()`, and Slate sets its appearance when it starts through `slate::application()` or `slate::hidden()`. It applies the accent, text size and locale in handlers it registers before `slate::attach`:

```rust
slate::look::on_accent(cx, |accent, _, cx| Theme::global_mut(cx).accent = rgb(accent).into());
slate::look::on_text_size(cx, |scale, window, _| window.set_rem_size(window.rem_size() * scale));
slate::look::on_locale(cx, |locale, _, _| component::set_locale(locale));
```

A Flutter app takes them when it starts through `SlateServer.runApp` in place of `runApp`, and reads the time from `package:clock`'s `clock`. Either app reports what it took in `/info`'s `look`. A run that checks the app took them, and baselines in a folder per look, are planned. [docs/time-and-look.md](docs/time-and-look.md) has the details.

Named test environments, which put the app's permissions, build and device in a known state before the first test, are planned in [docs/environments.md](docs/environments.md); none of it is built yet.

## Add Slate to an app

```toml
[dependencies]
slate = { git = "https://github.com/mrgnhnt96/slate", features = ["render"] }  # see "Two ways to capture"
```

```rust
slate::application().run(|cx| {                        // was gpui_kit::application()
    let options = slate::window_options(options, cx);  // no focus, SLATE_SIZE
    cx.open_window(options, |window, cx| {
        slate::attach(window, cx);                     // hide, then shoot or drive
        cx.new(|cx| MainWindow::new(window, cx))
    })?;
    slate::activate(cx);                               // was cx.activate(true)
});
```

All four calls do nothing unless the app was launched with `SLATE=1`, so the app behaves as before when you run it yourself. `slate::enabled()` tells the app whether it's hidden. All the unsafe code (the AppKit calls) lives in this crate, so an app can keep `unsafe_code = "forbid"`.

Under Slate:

- The app starts as an accessory app: no Dock icon, no menu bar, never the frontmost app. `slate::hidden(app)` does the same for an `Application` built some other way.
- The main window opens without focus, at `SLATE_SIZE` when the command passes `--size`.
- The window sits one level below the desktop picture (`kCGDesktopWindowLevel - 1`, -2147483624), lets clicks pass through, is on every Space, and stays out of window cycling and the Window menu. Moving it off screen isn't enough: macOS clamps a titled window back until a strip of it shows.
- GPUI stops drawing an occluded window on its own, so Slate has it draw and present a frame as soon as the window opens and every 50 ms after that until `SLATE_WAIT` is up. A view the app builds while rendering, and whatever it loads after that, shows in the shot. Then Slate presents one more fresh frame and takes the shot from it, or plays the steps and quits the app.
- Every other window the app opens is hidden the same way, with no call from the app: popouts, panels, settings and second windows, whatever options they open with. `slate::application()` (or `slate::hidden`, and `slate::attach` as a backup) replaces NSWindow's ordering methods for the app's process, so each window goes below the desktop before it's ordered in. No window ever becomes key to macOS (`makeKeyAndOrderFront:` only orders it in), `setLevel:` can't lift a floating panel or a pop-up above the desktop, and the app's `activateIgnoringOtherApps:` and `activate` do nothing, so opening a window never brings the app to the front. A GPUI window says it can be seen while it's open, so GPUI keeps drawing it. Steps, shots and the tree still act on the main window only.

### Wait for the app to settle

`wait for idle` waits until the hidden window has nothing left to draw or animate and nothing in its tree is `busy`, instead of a `wait 500ms` guessed long enough. The window can be still while the app waits on a fetch, though, and only the app knows that. Mark each load a test should wait for with `slate::loading`, held while the work runs:

```rust
cx.spawn(async move |this, cx| {
    let _loading = slate::loading("the inbox");       // until this is dropped
    let messages = fetch_inbox().await;
    this.update(cx, |inbox, cx| inbox.show(messages, cx))
})
.detach();
```

A wait that runs out names it: `still busy after 10000 ms: the app is loading the inbox`. The mark costs a lock and a map entry, and it's there with or without `SLATE=1`. [`GET /idle`](docs/protocol.md#get-idle) says how slate tells a frame or an animation is due.

#### Settle after every step

A test seldom needs `wait for idle` of its own: after each step that acts (a click, a key, a type, a scroll, a drag, a menu, a press, a touch the OS sends) slate waits for the app to be idle before the next step plays, for up to 2 s. A step that only looks (`expect`, `wait for`, `shot`) doesn't wait. The app must say when it's idle, as a GPUI app with this slate and a `slate_flutter` app do; with an older server the step plays as it always did.

The wait never fails the step: the step did what it does, and an app that shows a spinner for good would fail every step otherwise. When the app is still busy after the 2 s, the next step plays anyway, and the test gets one warning naming those steps and what was busy: `the app wasn't idle after steps 3 and 7: still busy after 2000 ms: an animation is running; the next step played anyway (settle off stops the wait)`. A test that has to wait longer says so with `wait for idle within 10s`, which fails when it runs out.

Turn it off for a whole project with `settle = false` under `[run]` in slate.toml, or set how long it waits with `settle` under `[timeouts]`. In a test, `settle off` turns it off for the lines after it, and `settle on` turns it on again:

```
test "the spinner spins" {
  click #refresh
  settle off            // the spinner never stops, so don't wait for it
  expect #spinner is busy
}
```

The run report shows the time each step spent settling, which counts in its time: `report.json` has `settle_ms` on the step, the test and the run, `--format verbose` and JUnit say `(1.20s, 300ms settling)`, and `report.html` shows it under the step's time. An app that plays its steps itself, without its server, waits for idle after each step that acts too, and can't leave it out: with `settle off` or `settle = false` its test gets a warning saying so.

## Two ways to capture

| | With the `render` feature | Without it |
| --- | --- | --- |
| Who captures | The app, with GPUI's `Window::render_to_image` (Metal) and WebKit's own picture of each web view | The `slate` command, with `screencapture -x -o -l <window>` |
| Permission | None | Screen Recording for the terminal running `slate` |
| Web views | Included (see below) | Included |
| Window chrome | GPUI's pixels only: no traffic lights, square corners | Traffic lights and rounded corners included |
| Colours | The exact sRGB values the app draws | Converted to the display's colour profile |

`render` turns on GPUI's `test-support` feature in the app (Cargo features unify), which `render_to_image` needs. When the app can't render, the command falls back to `screencapture` and says why.

### Web views in a rendered shot

`render_to_image` draws only GPUI's own scene, so a native view the app lays over its GPUI view, such as a `wry` WKWebView made with `build_as_child`, would come out as the bare background under it. With `render`, Slate also asks each web view that shows (not hidden, not fully transparent, not empty) for its picture with `-[WKWebView takeSnapshotWithConfiguration:completionHandler:]`. WebKit draws it in the app's own process, so it needs no Screen Recording permission either, and it works with the window below the desktop, even for a launch shot, where the window doesn't claim it can be seen. Slate scales the picture to the window's device pixels, lays it over GPUI's frame where the view sits (clipped to the window, faded by the view's alpha) and blends it, so whatever GPUI draws under a transparent page (`with_transparent`) shows through. Both `slate shoot` and a drive's `shot` step wait for the pictures before writing the PNG. If WebKit fails or takes more than 5 s, the app's shot has no image and says why, so it never shows a web view half drawn or missing. The command then falls back to `screencapture`, as for any shot the app couldn't render. Only web views are drawn in: another kind of native view would still be missing from a rendered shot.

## What the command and the app say to each other

| Variable | Set by | Meaning |
| --- | --- | --- |
| `SLATE=1` | command | Run hidden. Anything other than `1` is off. |
| `SLATE_SIZE=WxH` | command | Window size in points. |
| `SLATE_WAIT=<ms>` | command | Time from opening the window to the shot. |
| `SLATE_DIR=<folder>` | command | Where the app writes `shot.json` (and `shot.png` when it renders). Without it the app runs hidden and takes no shot. |
| `SLATE_STEPS=<file>` | command | The steps file to play. Needs `SLATE_OUT`; takes the place of `SLATE_DIR`. An app that serves leaves it to the command. |
| `SLATE_TOKEN=<hex>`, `SLATE_PORT=<port>` | command | Serve the [in-app protocol](docs/protocol.md) on that port with that token; the command sends the steps over it. |
| `SLATE_OUT=<folder>` | command | Where the app writes `<name>.png` for each shot step (in device pixels), `<name>.json` for each menus and tree step and `drive.json`. |
| `SLATE_PICK=1` | `slate pick` | Show the window with [the pick overlay](#point-at-a-control-and-get-its-selector). Needs `SLATE_TOKEN` or a debug build. |
| `SLATE_RECORD=<file>` | `slate record` | Show the window with the pick overlay and [record what's done in it](#record-a-test-by-using-the-app) as `.slate` lines, one to a line in that file, rewritten as each changes. Needs `SLATE_TOKEN` or a debug build. |

`shot.json` holds the window number (the CGWindowID), the scale factor, the size in points, and the rendered image's path or why there isn't one. `drive.json` holds how many steps played, each shot (the same fields plus its name), the names of the menu bar records and trees saved and the error that stopped the steps, if any. The types are in `slate::protocol`, `slate::steps` and `slate::tree`.

## Prove it

```sh
cargo test --workspace
scripts/prove.sh            # writes target/slate-proof/{render,screencapture}.png and drive*/
cargo test -p slate-cli --test shoot -- --ignored   # opens a hidden window
cargo test -p slate-cli --test web -- --ignored     # the web view example; one test needs Screen Recording
scripts/prove-servers.sh    # apps' own servers: an Android device, the booted simulator, a GPUI release build
scripts/prove-os-taps.sh    # touches the OS sends, on an Android device and the booted simulator (--iphone <udid> for a real iPhone)
scripts/bench-os-taps.sh    # times those touches; results in docs/os-taps-speed.md
crates/slate/examples/scripting/prove.sh --simulator <udid>   # the test language's scripting, on hello and slate_flutter
scripts/prove-visible.sh --simulator <udid>    # tests judge the screen: state expects, shows, visible and assume, on hello and slate_flutter
scripts/prove-looks.sh --simulator <udid>      # baselines hold with the clock unmasked, in light, dark, German and large text, on hello and slate_flutter
scripts/prove-watch.sh --simulator <udid>      # --watch runs once per save and --failed only what failed, on hello and slate_flutter
scripts/prove-pick.sh       # slate pick on hello: the overlay's outline and text, shots and the copied selector
scripts/prove-record.sh     # slate record on hello: each recorded line, then the file replayed hidden
scripts/prove-flutter-record.sh --simulator <udid>   # slate pick and record --to on the slate_flutter example, then the recording replayed
```

`scripts/prove-servers.sh` drives apps through their own servers, writing to `target/slate-proof/servers`. It builds the `slate_flutter` example in debug and release for the only adb device (`--android <serial>` to pick one) and for the booted simulator (`--simulator <udid>`), where the release app is the iPhone build that [`scripts/ios-sim-release.sh`](scripts/ios-sim-release.sh) converts, since Flutter builds no release apps for the simulator. On the simulator it also launches the release app with only `SLATE_PORT`, and with a malformed token, and checks that neither opens a port and that the malformed token's reason is printed. It needs `flutter` on `PATH` or in `$FLUTTER`. For each build it launches the app the way a person would and checks that a release build opens no socket and prints nothing. Then it connects with `slate connect` and plays [`example.slate`](packages/slate_flutter/example/example.slate) over `slate drive --to`: waits, expects, taps, typing into a field, switching a switch, and a drag in stages (`press`, `move to`, `release`) checked and shot mid-drag. On a fresh launch it presses, long-presses, scrolls the list a page, focuses and types with `slate act` and checks the tree shows each one. Last it takes a shot and checks that a request with a wrong token, a malformed one and none gets `401`. `--mac` does the same for `crates/slate/examples/hello.rs` built for release, and plays `hello.nodes.slate`, `hello.actions.slate` and `hello.checks.slate` over the server.

`crates/slate/examples/scripting/prove.sh` plays [`scripting.slate`](crates/slate/examples/scripting/scripting.slate), one suite that uses every form of [the test language's values](#values-and-data): indexing, `${…}` in text, selectors and commands, `if`, `return`, the stages and `??`, shell, file, env, log and save, dates and made-up data, node frames, `http`, before-all values and a test for each row of data. It starts `api.py`, a small HTTP server on a free port, for the suite's `http` lines (a `shell` line can't: what it starts is stopped when the line ends), and plays the suite against the hello example built for release and, with `--simulator <udid>`, the `slate_flutter` example on that booted simulator, where `SCRIPTING_APP` picks each app's ids from `data/ui-<app>.json`. Around the runs it checks that `slate check` reads the suite and names the line of each problem in a broken copy, that the language server finds no problem in the suite, one on each broken line, and has hover and completion for each form (`lsp_probe.py`), and that the VS Code grammar test passes. It writes `target/scripting/results.tsv` and exits 1 when any check fails.

`scripts/prove-visible.sh` plays [`visible.slate`](crates/slate/examples/visible/visible.slate), which checks [what the screen shows](docs/visible-state.md): each state the app reports, with `is` after the step that changed it, so the node's area has to change too (`selected` rows, a `checked` box, an `expanded` dropdown, `focused` fields and lists, `disabled` and `invalid` on the phone), `shows`, `visible` and `hidden`, and `assume` on values read from a file. Its `@hello` tests play on the hello example built for release with `render`, and with `--simulator <udid>` its `@flutter` tests on the `slate_flutter` example on that booted simulator, in one launch. It also builds hello with `HELLO_UNDRAWN_ROW=1`, where row 3 is selected in the tree but draws no highlight, plays a copy of the `@hello` tests on it and checks it fails at `expect #row-3 is selected`, saying the row is selected in the tree but its area looks the same, and nowhere else. Around the runs it checks that `slate check` flags an `expect` on a script value and offers `assume`, and that `report.json` lists each state change with its before and after crops. It writes `target/slate-proof/visible/results.tsv` and exits 1 when any check fails. Neither app can set `busy` or `current`; only a web view in a Mac app reports them.

`scripts/prove-pick.sh` launches hello under `slate pick` and, without touching the Mac's pointer or keyboard, plays a move onto each of six controls and a click with `slate act`. For each it checks that `#slate-pick-outline` sits on the control's frame and is labeled with its selector, that the panel says the selector, role, label and states, that the click put the selector on the clipboard and never reached the app, and saves a shot with the overlay. Then it checks that an option-click reaches the app, and that closing the window quits the app and ends `slate pick`. It writes `target/slate-proof/pick/results.tsv` and the shots, and exits 1 when any check fails. It overwrites the clipboard.

`scripts/prove-record.sh` launches hello under `slate record --size 800x500` and, without touching the Mac's pointer or keyboard, plays a session into it with `slate act`: clicks on the button, the field and a row, typing, a key, a scroll over the rows, a drag of the chip onto a bin, a click on the checkbox, and option-clicks on the checkbox and the button. It checks that the option-clicks never reached the app, that the overlay says the last line recorded (a skip while the screen is locked, since macOS doesn't put the overlay on a locked screen), that closing the window ends `slate record`, each line of the recorded test and its `app` block, and that `slate drive` replays the file hidden and the test passes. It writes `target/slate-proof/record/results.tsv`, `recorded.slate` and the replay's run folder, and exits 1 when any check fails.

`scripts/prove-flutter-record.sh` builds the `slate_flutter` example for the simulator and connects to it, then touches it from the simulator's OS with `idb ui tap` and `idb ui text`, never inside the app. Under `slate pick --to` it holds a finger on the Add button and checks that the overlay's card shows `#add`, that `slate pick` printed and copied it, and that the app's count didn't move; then Done ends it. Under `slate record --to` it taps Add twice, holds Hold, types a name and makes a check on the count, and checks the card says the last line recorded, that the app got every touch but the check's, that Done ends `slate record`, and each recorded line. Last it relaunches the app and replays the file with `slate drive --to`, which has to pass. It writes `target/slate-proof/flutter-record/results.tsv`, `recorded.slate`, `overlay.png` and the replay's run folder, and exits 1 when any check fails. It puts the clipboard back.

`scripts/prove-looks.sh` plays [`looks.slate`](crates/slate/examples/looks/looks.slate), whose `slate.toml` [fixes the clock](docs/time-and-look.md) at `2026-03-14T09:26` UTC, in four looks: `light`, `dark`, `de-DE` (light, in German) and `text-1.5` (light, text half as large again), every one but `de-DE` in `en-US`. It launches the app once for each look with that look's flags and `--var look=<look>`, so each compares against its own baseline, `baselines/<kit>-<platform>/<look>.png`. Each test reads the date and time the app shows, then compares the whole window with tolerance `0` and nothing masked, the clock included. It plays the `@hello` tests on the hello example built for release and, with `--simulator <udid>`, the `@flutter` tests on the `slate_flutter` example on that booted simulator, and plays every look twice, from a fresh launch each time: both runs have to match exactly. It checks that no two looks of an app draw the same picture, and plays a copy whose `slate.toml` doesn't fix the time on each app, which has to fail at its `compare`. `--update` records the baselines again first. The Flutter baselines are an iPhone 17 simulator's: another size of phone fails them. It writes `target/slate-proof/looks/results.tsv` and exits 1 when any check fails.

`crates/slate/examples/web.rs` hosts a transparent `wry` web view over a yellow GPUI box, with a purple block over the page's top half that turns teal when clicked. The `web` tests shoot and drive it with `render` and check the block's colour and GPUI's yellow through the rest of the page, then compare the app's render of the web view's box with `screencapture -l` of the same window, converted to sRGB. One plays `web.nodes.slate`, which opens a details, presses a button and types into a field in a shadow root and clicks a link, all by node, and checks the trees it saved.

`scripts/prove.sh` shoots the example app in `crates/slate/examples/hello.rs` both ways, then drives it both ways with `crates/slate/examples/hello.steps.json`: it types into a text field, clicks a button twice, focuses a list and moves its selection with `j` and `k` (bound only in the list's key context), opens a palette with `cmd-k`, scrolls and resizes. Then it drives the rendering build by its accessibility tree alone with `crates/slate/examples/hello.nodes.json` (waits for the card built in render, focuses the text field and types into it, presses the button twice, focuses the list, presses and clicks rows) and checks the tree it saved shows the typed text, the button pressed twice and the list focused. Then it plays `crates/slate/examples/hello.popout.json`, which opens a "hello popout" window with the "Pop out" button and a second one with `cmd-n`, each with GPUI's default options (shown, with the focus) and no Slate call, and checks all three windows were seen at once. Then it plays the node actions with `crates/slate/examples/hello.actions.json` (hovers, double, right and long presses a pad, clicks 30% along a slider and sets it to 80 through accessibility, clears and sets the text field, chooses a fruit in a dropdown, drags a chip into a bin, drops two files from `crates/slate/examples/files` and scrolls the list until row 20 shows, back to the top and by ticks) and checks the slider and the field. Then it checks the example with `crates/slate/examples/hello.checks.json` (`expect` and `until` on visible, hidden, enabled, focused, text tests, row counts and the slider's value) and plays `crates/slate/examples/hello.checks-miss.json`, which must time out naming the button nearest the misspelled id it waits for. While each run goes it asks System Events for the frontmost app every 100 ms, and every 200 ms asks CGWindowList for every window of the example's, and fails if the example ever becomes frontmost or any of its windows isn't below the desktop. It also fails if a shot in the drive looks just like the one before it, and runs the ignored `shoot` test on the rendering build, which fails unless the card built during render shows loaded. The example changes what it draws after it opens (a counter, a "Loaded" card, and a card whose view it builds while rendering once that card has loaded, which then loads 60 ms later), so the PNGs show the hidden window kept drawing, and its status line shows whether GPUI sees the window as active and how many focus events the list heard. Last it runs the ignored `web` tests on a rendering build of the web view example.
