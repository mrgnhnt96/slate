# Visible state

The rules for what a Slate test may judge: only what the screen shows, so a test passes only when a person looking at the app could see the result.

This page is the spec the checks are built to. [Where it stands](#where-it-stands) says what's built and where that's narrower than the rules. Where this page and the code disagree, one of them is a bug.

**Contents:** [The rule](#the-rule) · [Screen values and script values](#screen-values-and-script-values) · [Checking a script value with assume](#checking-a-script-value-with-assume) · [The states the tree reports](#the-states-the-tree-reports) · [A state change has to show](#a-state-change-has-to-show) · [Visible](#visible) · [Reading the drawn text with shows](#reading-the-drawn-text-with-shows) · [What Slate ignores](#what-slate-ignores) · [The run report](#the-run-report) · [Where it stands](#where-it-stands)

## The rule

The UI is the only thing a test judges. A check passes when the app shows what it says, and never because the app holds a value that nothing on screen shows.

Slate reads the screen in two ways:

- **The tree.** The accessibility tree is the app's own account of what it shows: each control's role, text, frame and states. Checks on text, counts and frames trust it, as a screen reader does.
- **The pixels.** A shot of the window, or of a node's area in it. A check on a state also looks at the pixels, because a state is where the tree and the drawing most often part: a row the tree calls selected with no highlight. `visible` looks at them, and `shows` reads the text drawn in them when a test asks.

Scripts still have their place. `shell`, `http`, `file` and the rest set the app up and fetch the values a test expects, but what a check judges comes from the screen.

## Screen values and script values

Every value in a test comes from the screen or from a script.

| Value | From |
| --- | --- |
| A check on a node: `#send`, `#send is enabled`, `count(row in #inbox) == 3` | The screen |
| `text(…)`, `number(…)`, `count(…)`, `node(…)` and its fields (`.frame`, `.width`) | The screen |
| `find …` and the records it makes | The screen |
| What `shows` reads | The screen |
| `shell json`, `csv`, `text`, `result` | A script |
| `file json`, `csv`, `text` | A script |
| `http get`, `post`, `put`, `patch`, `delete` | A script |
| `env(…)`, run variables and secrets | A script |
| `random …`, `uuid`, `now`, `date "…"` | A script |
| Inline data: `"text"`, `42`, `[1, 2]`, `{name: "Ann"}` | A script |

A value worked out from others is from the screen when any part of it is: `number(#badge) - 1`, `mail | filter .dots > 0`, a `let` of either, a `for` loop over `find`, and a function call whose `return` is. Anything else is from a script: a `let` of a `shell` line, a field of an `http` reply, a `for` loop over `file json`.

An `expect` or `wait for` that compares values judges its left side, the subject. The subject has to be from the screen; the right side, the expected value, can be anything:

```text
let user = file json "fixtures/user.json"
let r = http get "http://localhost:8080/api/unread"
expect text(#greeting) == "Hi " + user.name    // fine: the screen against a file's value
expect number(#unread-badge) == r.body.count   // fine: the screen against the server's count
expect r.status == 200                         // flagged: nothing on screen is judged
```

`slate check` and the editor flag an `expect` or `wait for` whose subject is from a script, before anything runs. The fix they offer depends on the line:

| The line | The fix offered |
| --- | --- |
| Only the right side reads the screen: `expect 3 == count(row)` | Swap the sides. |
| Neither side reads the screen: `expect r.status == 200` | `assume r.status == 200`. |
| It reads a state as a value: `expect node(#row-3).selected == true` | `expect #row-3 is selected`, so the [state check](#a-state-change-has-to-show) looks at the pixels. |

A check written in a JSON steps file is always on a node, so the rule never fires there.

## Checking a script value with assume

`assume` checks a script value: that a fixture loaded, that the server answered, that a command worked. It takes any condition `expect` takes on values (`==`, `!=`, `>`, `<`, `>=`, `<=`, `between … and …`, `contains`, `starts with`, `matches /re/`, `is empty`, each also after `not`):

```text
test "unread count matches the server" {
  let r = http get "http://localhost:8080/api/unread"
  assume r.status == 200
  assume r.body.count > 0
  expect number(#unread-badge) == r.body.count
}
```

An `assume` that doesn't hold stops the test as an error, not a failure (exit code `3`): the test never got to judge the app. The report shows what it assumed as expected and the value as actual, as it does for a missed `expect`.

An `assume` is never a UI check. `slate check` flags an `assume` whose subject reads the screen, and offers `expect` in its place. `assume` doesn't wait, and there is no `assume` step in a JSON steps file.

## The states the tree reports

Each node in the tree carries eight states. A `tree` step writes them, a selector filters on them (`row[selected]`, `textinput[invalid]`), `node(…)` and `find` read them as fields, and `is` checks them (`expect #row-3 is selected`, `is not busy`).

| State | Holds when | The visible tell it needs |
| --- | --- | --- |
| `selected` | A row, tab or item is the chosen one of its set. | A fill, bar, outline, bold text or check mark its unselected siblings don't have. |
| `checked` | A checkbox, switch or radio button is on. | The box shows its mark, the switch's knob moves and changes colour, the radio fills. |
| `expanded` | A disclosure, tree row, menu or popup is open. | The arrow turns or flips, and the content it opens shows. |
| `disabled` | A control can't be used. | Dimmed text and fill: lower contrast than when it's enabled. |
| `focused` | A node has the keyboard focus. | A focus ring or border, or the caret in a text field. |
| `busy` | A node is loading or working. | A spinner, progress bar, placeholder shapes or a loading label in its area. |
| `invalid` | A field's value fails its validation. | A red border, an error icon or the error text, in the node's area. |
| `current` | A node is the one you're on: the page, step or place in a set of links or steps. | A fill, underline, bar or marker the others don't have. |

`disabled` is the tree's `enabled` field turned around: a node is `disabled` when `enabled` is `false`. The other seven are written as `true` or `false` when the app sets them, and left out when it doesn't. `is disabled` and `is enabled` hold on every node; `is` with any other state needs a node the app gave that state, and otherwise fails saying the node isn't something that has it.

Where each state comes from:

| State | GPUI (AccessKit) | Flutter (semantics) |
| --- | --- | --- |
| `selected` | `.aria_selected(bool)`: AccessKit's `selected` | `Semantics(selected:)`: the `isSelected` flag |
| `checked` | `.aria_toggled(Toggled)`: AccessKit's `toggled` | `Semantics(checked:)` or `Semantics(toggled:)`: `isChecked` or `isToggled` |
| `expanded` | `.aria_expanded(bool)`: AccessKit's `expanded` | `Semantics(expanded:)`: `isExpanded` |
| `disabled` | AccessKit's `disabled` | `Semantics(enabled: false)`: `isEnabled` |
| `focused` | The window's focused element | `isFocused` |
| `busy` | AccessKit's `busy` | No flag in Flutter's semantics |
| `invalid` | AccessKit's `invalid` | `Semantics(validationResult: SemanticsValidationResult.invalid)` |
| `current` | AccessKit's `aria_current`, any value but `False` | No flag in Flutter's semantics |

GPUI's `div` (gpui-fast 0.1.11) has builders only for `selected`, `expanded` and `toggled`, so a GPUI app has no way yet to set `disabled`, `busy`, `invalid` or `current`. Neither has Flutter for `busy` and `current`. The tree reports those states once the app can set them; until then they're left out.

## A state change has to show

An `expect <node> is <state>`, or `is not <state>`, after the step that changed that state fails when the node's area looks the same as it did before that step. The tree saying it changed isn't enough: a person has to be able to see it.

```text
test "selecting a row" {
  tap #row-3
  expect #row-3 is selected
}
```

If `tap #row-3` makes the tree say `row-3` is selected but draws no highlight, the expect fails, naming the node and the state, with both crops in the report:

```text
✗ selecting a row
    inbox.slate:3: expect "row-3" is selected
      "row-3" is selected in the tree, but its area looks the same as before `click "row-3"` (line 2)
```

The crops are saved beside the test's other files as `step-<n>-before.png` and `step-<n>-after.png`, `<n>` the expect's step number, and the report shows them with the step.

How the check works:

1. In a test that checks a state, Slate takes a shot of the window just before each step that acts on the app, and keeps the tree from that moment. A step acts when it sends input or changes the app: any `click`, `hover`, `unhover`, `move to`, `long press`, `tap`, `press`, `type`, `set`, `clear`, `focus`, `choose`, `scroll`, `drag`, `drop`, `menu`, `resize`, `back`, `home` or `tap os`. `wait`, `wait for`, `expect`, `assume`, `shot`, `tree`, `menus`, `compare`, `record`, `stop record`, `let`, `log` and `save` don't act. For a step the app plays with the pointer (a `click`, `long press`, `drag`, `drop`, or a `scroll` over a node or point), Slate first hovers its place, when the app's server hovers, and takes the shot then, before the button goes down, so the hover the step leaves doesn't count as the change. A step that goes to the phone's OS gets no hover. A test that checks no state takes none of these shots. The last 64 acting steps are kept; a state changed further back is checked on the tree alone.
2. When the expect runs, Slate finds the step that last changed the state it names on that node: the latest acting step whose tree before had the node with another value of that state. It finds the node in that tree with the expect's own selector.
3. It crops the node's frame from that step's shot and from a fresh one, each at the node's frame at the time, so a node that moved is still compared with itself.
4. The area changed when the two crops differ in size, or any pixel differs by more than 8 of 255 in red, green, blue or alpha, the same step `compare`'s default `tolerance` allows. Unlike `compare`, it counts pixels that are fully transparent in either crop, so a mark drawn where nothing was counts as a change. Changed, the expect passes; the same, it fails.

The check is loose on purpose. It asks whether the area changed, not whether it changed to the right look: there's no per-state appearance to match, and no baseline. It catches a state with no tell at all. A wrong tell, such as a highlight on the wrong row's neighbour, is [`compare`](../README.md#screenshot-baselines)'s job. Anything else that changes the area in the same step also counts as the change: a caret blinking, an animation, a second state changing with it.

The tell has to be inside the node's frame. An error message drawn under a field, outside its frame, doesn't make the field's `invalid` show. Give the field a red border or an icon, or make the message part of the field's node.

When there's nothing to compare, the expect checks the tree only, and the report marks it **tree only** (`expect "row-3" is selected → tree only`):

- The node had the state when the test began, or came into the tree with it.
- The selector picks no node, or more than one, in the tree from before the step.
- The app takes no shot: a GPUI app without slate's `render` feature, or a server with no `GET /shot`.
- The steps play inside the app, in a release build that plays its own steps: it has no shots to compare.

`wait for <node> is <state>` waits until the tree holds the state and the node's area has changed, looking every 250 ms, so a highlight that fades in after the tree flips passes once it shows. When it runs out of time, it fails the same way, with the last crops it took: `… looks the same as before `click "row-3"` (line 2) after 3000 ms`. An `expect` looks once, so use `wait for` when the drawing trails the tree.

A state expect on a node that isn't [visible](#visible) after the step fails, saying so (`"row-30" is selected in the tree, but it's out of view`): a person couldn't see its state either. Scroll it into view first. A state with nothing to compare is checked on the tree alone, out of view or not.

Only `is <state>` and `is not <state>` take this check, `is enabled` among them as `disabled` turned around. A selector that filters on a state (`expect row[selected] in #inbox`), `count(…)`, a value line that reads a state (`expect node(#row-3).selected == true`) and an `if` don't.

## Visible

`is visible` holds when exactly one node matches and a person could see it:

- Its middle is inside the window.
- Its middle is inside every scroll area and clip it's in.
- It isn't hidden, and isn't drawn fully transparent.
- No node drawn above it covers its middle: what's on top at that point is the node or something inside it.
- It's painted: its area isn't one flat colour the same as what's just outside its frame. An empty box the colour of the panel it sits on isn't visible.

`is hidden` holds when no node that matches is visible, or none matches at all. A node that's partly covered or partly scrolled out counts as visible while its middle shows, the same point a click on it lands.

## Reading the drawn text with shows

`expect <node> shows "text"` reads the text drawn in the node's area, not the text the tree gives it:

```text
expect #unread-badge shows "3"
wait for #status shows "Saved" within 3s
```

Slate takes a fresh shot of the window and reads it with Apple's Vision text recognition on the Mac, with no language correction, so a code or a lone digit reads as it's drawn. On a phone connection, the shot is the one the app's server sends, read the same way on the Mac. Vision reads the whole shot, and Slate keeps the text drawn inside the node's frame: each line inside it, and of a line that crosses its edge, the characters whose middles are inside. Vision finds a lone `3` in a badge when it reads the window around it, and often misses it in the badge cut out alone. The read text is its lines in reading order (top to bottom, lines side by side left to right), joined with spaces, with each run of spaces cut to one; the check holds when that contains the expected text, with the same treatment of spaces. Case counts.

When it doesn't hold, it fails with what it read:

```text
"unread-badge" doesn't show "3": it reads "8"
"status" doesn't show "Saved": it reads nothing
```

`shows` on a node that isn't [visible](#visible) fails, saying so. `wait for … shows` reads a fresh tree and shot each time it looks, every 250 ms, until it holds or its time runs out. An `if` reads the screen the same way. A shot the app can't take, or a host that isn't a Mac, stops the test as an error.

`shows` needs the slate command and the app's server: a GPUI app launched by `slate drive`, with slate's `render` feature, or a connection. A release build that plays its own steps fails a `shows`, saying so.

Reading the screen is slow next to reading the tree (a read takes about a quarter of a second), so it runs only when a test asks for it with `shows`. `text(#node)` and every other check read the tree's text and never read pixels.

## What Slate ignores

A change on screen with no change in the tree is never checked and never fails a test. Hover, animation, a chart redrawing, a blinking caret: Slate looks at pixels only to back a state the tree reports, to tell whether a node is [visible](#visible), and for `shows` and `compare`. To check a whole look, against a picture you approved, use [`compare`](../README.md#screenshot-baselines).

## The run report

In a test that checks a state, `report.html` and `report.json` list, under each acting step, the states it changed on each node: `#row-3 selected false → true`, `#save disabled true → false`. A state the app doesn't give a node counts as `false`. A node without an id is named by its role and text (`Button "Send"`). Beside each change are crops of the node before and after the step, side by side. A state expect that failed marks its pair, and one that checked the tree only says **tree only**.

A node that came into the tree, or left it, during the step is listed as added or removed, with no state changes and no crops; of a whole part of the tree that came or went, only its top node is listed. A hidden node counts as not in the tree.

The tree and shot after a step are the ones from just before the next step that acts, or from the end of the test for the last one, so what the app changes in its own time, during a `wait`, is listed under the step before it. A test that checks no state takes no shots and lists no changes. Without a shot (the cases [above](#a-state-change-has-to-show)), the changes are listed without crops, and a node scrolled out of sight gets none.

In `report.json`, each step has a `changes` list:

```json
{"node": "#row-3", "change": "state",
 "states": [{"state": "selected", "from": false, "to": true, "failed_step": 2}],
 "before": "captures/inbox/step-1-change-1-before.png",
 "after": "captures/inbox/step-1-change-1-after.png"}
```

`change` is `state`, `added` or `removed`; `failed_step` is there when a state check at that step failed on the change.

## Where it stands

| Part | Today |
| --- | --- |
| Tree states | All eight are in the tree, selectors and node fields. A Mac app reports `selected`, `checked` and `expanded` from what the app set (a row's `selected` included), with `disabled` and `focused`; a web view in it adds `busy`, `invalid` and `current`. A Flutter app reports `selected`, `checked`, `expanded`, `disabled`, `focused` and `invalid`. |
| `is <state>` | Built: after the step that changed it, the node's area has to look different, through the `slate` command. A release build that plays its own steps checks the tree only. |
| `is visible` | Its middle is in the window, not scrolled out of a scroll area, web view or list, and not `covered` by a node drawn over it. The slate command also takes a shot when the tree says a node is visible (or isn't hidden) and fails one whose area is one flat colour, the same as at least half of the 2-point ring around it, to 8 of 255. An app that can't take its own shot, and a steps file the app plays itself, judge the tree alone. A list, table, grid or tree clips its rows like a scroll area, whether or not it says it scrolls: a GPUI `overflow_y_scroll` list has no scroll role or action in the tree, and its rows scrolled out of it keep frames outside it. Other clips aren't in the tree, so they don't count. A fully transparent Flutter widget leaves the semantics tree; a transparent GPUI one is caught only where it would sit on a flat colour. |
| `shows` | Built: on the Mac and on a phone connection's shot, read with Vision on the Mac. |
| Script values | Built as written above: `slate check` and slate-lsp flag them, and `assume` checks them. |
| The report | Built: `report.html` and `report.json` list each step's state changes, in tests that check a state. |
| The proof | [`scripts/prove-visible.sh`](../scripts/prove-visible.sh) plays [`visible.slate`](../crates/slate/examples/visible/visible.slate) on the hello example and the `slate_flutter` example on an iOS simulator, and checks that a hello build with row 3 selected in the tree but not drawn fails at `expect #row-3 is selected`. `busy` and `current` aren't in it: neither app can set them. |
