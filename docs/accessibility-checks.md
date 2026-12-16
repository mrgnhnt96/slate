# Accessibility checks

`slate doctor accessibility` and the `check accessibility` step report what a person using VoiceOver or a keyboard runs into on a screen: controls with no label, controls Tab can't reach, a Tab order that jumps against the reading order, text too faint to read and targets too small to hit.

**Contents:** [Run the checks](#run-the-checks) · [The checks](#the-checks) · [Skip a node](#skip-a-node) · [The JSON](#the-json) · [Fail a test on findings](#fail-a-test-on-findings) · [See each check catch something](#see-each-check-catch-something) · [Limits](#limits)

## Run the checks

The command checks the screen a connected app shows now:

```sh
slate doctor accessibility --to app
```

`slate doctor a11y` is the same command. With `--steps`, it plays tests and checks the screen as each test starts and after each of its steps:

```sh
slate doctor accessibility --to app --steps tests/*.slate --skip a11y.skip
```

It prints a line for each finding, then a count:

```text
no label: Button #close, VoiceOver says only what it is, not what it does, at the start of sends mail
tab can't reach: Button "Archive" #archive, Tab never focuses it, at the start of sends mail
tab order: Button "Send" #send → TextInput "To" #to, the one Tab goes to next reads before it, at the start of sends mail
low contrast: Label "Draft saved", 2.84:1, needs 4.5:1: text #999999 on #ffffff, after compose.slate:7 type "Hi"
small target: Button "Bold" #bold, 16x16 points, needs 24x24 or room around it (Button "Italic" #italic is too close), after compose.slate:4 tap #format
5 findings: 1 no label, 1 tab can't reach, 1 tab order, 1 low contrast, 1 small target (6 screens checked)
```

Each line is the check, the node (role, label and `#id`), what's wrong and the first screen it was seen on. A finding on several screens is told once. Lines starting `note:` say what couldn't be checked and why. The last line counts the findings, the screens checked, the screens the app didn't give (`not read`) and the nodes the skip file left out (`skipped`).

The flags are the ones `slate doctor ids` takes: `--to`, `--steps`, `--skip`, `--json` and `--out`, and with `--steps`, `--tags`, `--exclude-tags`, `-t`, `--var`, `--config` and `-- app` work as for `slate drive`. With `--steps`, the run is told on stderr and its reports are thrown away unless `--out` names a folder.

It exits 1 when it finds anything, else as the run did. Notes don't make it fail.

The app has to serve its tree (`GET /tree`). The contrast check also needs `GET /shot`, and the Tab checks need the `key` act form, which GPUI apps do and Flutter apps don't ([`POST /act`](protocol.md#post-act)). A check the app can't serve is left out with a note.

## The checks

The checks read the [accessibility tree](protocol.md#get-tree) and leave hidden nodes out. When the screen shows a dialog, they check only what's in the one in front, the last in the tree: the rest is dimmed behind it and out of the keyboard's reach until it closes, and is checked on the screens where it's in front. A *control* is a node a test would act on: a button, checkbox, combo box, link, menu item, popup button, radio button, slider, switch, tab or text field, or any node with a `press`, `long_press`, `set_text`, `set_value`, `increase`, `decrease`, `increment` or `decrement` action. It's the same rule `slate doctor ids` uses for a control with no id.

| Check | Name | Flags | Basis |
| --- | --- | --- | --- |
| [No label](#no-label) | `label` | A control with no text on it or in it | WCAG 4.1.2 |
| [Tab can't reach](#tab-cant-reach) | `tab` | A control Tab never focuses | WCAG 2.1.1 |
| [Tab order](#tab-order) | `order` | Tab going to a control that reads before the one it left | WCAG 2.4.3 |
| [Low contrast](#low-contrast) | `contrast` | Text under 4.5:1 against what's behind it, large text or a control's own text under 3:1 | WCAG 1.4.3, 1.4.11 |
| [Small target](#small-target) | `size` | A target under 24x24 points with another target too close | WCAG 2.5.8 |

The name is what a [skip file](#skip-a-node) and the [JSON](#the-json) call the check.

### No label

A control is flagged when neither it nor any shown node inside it has a label. VoiceOver then says only its role, "button", and not what it does. A row whose text is in a child label passes. Clipped controls are checked too.

### Tab can't reach

The doctor presses Tab through the window and reads which node has the focus after each press. It stops when the focus comes back to a node it has already been to, after three presses that focus nothing when nothing has had the focus yet, or after twice as many presses as the screen has controls, plus four (300 at most).

An enabled, unclipped control is flagged when Tab never focused it or anything inside it. A control inside a list, table, grid, tree, outline, tab bar, radio group, menu, menu bar or toolbar that Tab focused passes, because the arrow keys reach it from there. Menu items aren't checked, because the arrow keys move through an open menu.

When Tab focuses nothing at all, that's one finding for the whole window: `tab can't reach: the window, Tab focuses nothing: none of its 4 controls reaches the keyboard`.

Afterwards the doctor gives the focus back, with the `focus` act, to the node that had it before the first press. It can't when that node has no `focus` action, or when nothing had the focus: then the focus stays where Tab left it. With `--steps`, a screen with the same controls as one already walked isn't walked again.

When a text field has the focus and the first Tab types into it, the doctor puts the field's text back (with `set_text`, or Backspace when the field has no `set_text`) and stops: Tab and order aren't checked on that screen, and its notes say `Tab types into` the field.

GPUI moves the focus on Tab only when the app binds Tab to `focus_next`, so an app with no such binding gets the "Tab focuses nothing" finding. While nothing has the focus, GPUI sends keys only to the window, not to the app's views, so a binding on a view never hears the first Tab either. Give the root view a focus handle and focus it when the window opens, as `crates/slate/examples/hello.rs` does.

### Tab order

The reading order is the tree's order: depth first, as VoiceOver reads it. The doctor takes the nodes Tab went to, from the one that reads first, and flags each press that goes to a node reading before the one it left. The finding names both: `tab order: Button "Send" #send → TextInput "To" #to`.

The order is checked only from the Tab walk, so an app the doctor can't press Tab in gets neither Tab check.

### Low contrast

The doctor takes a shot of the window and looks at the pixels in each node's frame:

| Node | Where it looks | Needs |
| --- | --- | --- |
| Text: a `Label`, `StaticText`, `Text`, `Heading` or `Paragraph` with a label | The whole frame | 4.5:1, or 3:1 for large text |
| A text field with a value | The frame, 3 points in from its edge | 4.5:1, or 3:1 for large text |
| A control with a label and no shown node inside it, such as a button drawn as one node | The frame, 2 points in from its edge | 3:1 |

It looks only at the part of the frame inside the lists and scroll areas the node is in, so a row half out of its list is measured where it shows, not over the list's border.

The colour behind is the colour most of the frame's pixels are. Ink is every pixel at least 1.1:1 from it, but not the frame's outline: ink joined to a corner of the frame through pixels of about the corner's colour, such as what's behind a rounded card's corners or a border around it, and a point round that, where it blends. Text that touches a corner of its frame is left out with it. and the text colour is the ink pixel at the 90th percentile of contrast, which is past the blended edges of the glyphs and short of a stray pixel. A frame with fewer than three ink pixels isn't checked. Text is large when its tallest line of ink, in points, divided by 0.85, is 24 points or more: WCAG's 18pt.

Disabled and clipped nodes aren't checked. The ratio is WCAG's (lighter luminance + 0.05) / (darker + 0.05), rounded down to two places, so 4.49 fails 4.5.

### Small target

An enabled, unclipped control under 24 points wide or tall is flagged only when another target is too close. This is WCAG 2.5.8's spacing exception: a 24-point circle centred on each small target must not reach another target.

- **Another small target:** too close when their centres are under 24 points apart.
- **A target 24x24 or larger:** too close when it's under 12 points from the small target's centre.

A control inside another, or around it, doesn't count as too close. A small target with room around it isn't flagged.

## Skip a node

A skip file says which nodes to leave out. It's the format `slate doctor ids` reads: one [selector](../README.md#selectors) a line, `//` before a comment. A selector alone leaves its nodes out of every check. A check's name and a colon before it leaves them out of that check only:

```text
// The window's own close button draws no label of its own.
label: #close
// A hint that's meant to be faint.
contrast: Label "Optional"
#legacy-toolbar
```

Pass it with `--skip a11y.skip`, or name it in [the step](#fail-a-test-on-findings). A Tab order finding is left out when either of its nodes is skipped from `order`. A line that doesn't read fails before anything is checked, with its file and line number: `a11y.skip:3: …`.

A line whose text before the first colon isn't a check name reads whole as a selector, so `Label "Time: now"` works.

## The JSON

`--json` prints one object instead of the text:

```json
{
  "screens": 6,
  "unread": 0,
  "findings": [
    {
      "check": "contrast",
      "node": "Label \"Draft saved\"",
      "detail": "2.84:1, needs 4.5:1: text #999999 on #ffffff",
      "at": "after compose.slate:7 type \"Hi\"",
      "ratio": 2.84,
      "needs": 4.5
    },
    {
      "check": "order",
      "node": "Button \"Send\" #send",
      "detail": "the one Tab goes to next reads before it",
      "at": "at the start of sends mail",
      "to": "TextInput \"To\" #to"
    },
    {
      "check": "size",
      "node": "Button \"Bold\" #bold",
      "detail": "16x16 points, needs 24x24 or room around it (Button \"Italic\" #italic is too close)",
      "at": "after compose.slate:4 tap #format",
      "size": [16.0, 16.0]
    }
  ],
  "skipped": 2,
  "notes": []
}
```

| Field | What it holds |
| --- | --- |
| `screens` | Screens checked |
| `unread` | Screens the app didn't give |
| `findings` | One object a finding: `check` (a [check's name](#the-checks)), `node`, `detail`, `at` (the first screen it was seen on), and only where they apply, `to` for `order`, `ratio` and `needs` for `contrast`, and `size` (width and height in points) for `size` |
| `skipped` | How many different nodes the skip file left out of a check |
| `notes` | What couldn't be checked, and why |

## Fail a test on findings

The `check accessibility` step runs the checks on the screen the app shows when the step plays, and fails the test when they find anything:

```text
test "compose is usable" {
  tap #compose
  check accessibility
  check accessibility skip "a11y.skip"
}
```

The skip file is named from the folder of the file the step is written in. The failure lists each finding and note:

```text
2 accessibility findings
  no label: Button #close, VoiceOver says only what it is, not what it does
  low contrast: Label "Draft saved", 2.84:1, needs 4.5:1: text #999999 on #ffffff
```

A skip file that's missing or doesn't read is an error, not a failure.

In a steps file the step is `{"accessibility": {}}`, or `{"accessibility": {"skip": "a11y.skip"}}`. It plays only over the app's server: `slate drive --to`, slate.toml's app run as instances, or an app launched after `--` that serves. An app that plays its steps itself stops with an error at this step. It isn't an act form: [`POST /act`](protocol.md#post-act) answers `400 bad_request` to one.

The step presses Tab through the window like the command does, every time it plays. When nothing had the focus before, the focus stays where Tab left it, so put the step where a test doesn't type next, or focus a node after it.

## See each check catch something

The hello example passes every check. Launched with `--break` and a check's name, it gets that check wrong once:

```sh
cargo build -p slate --example hello --features render
slate doctor a11y --steps crates/slate/examples/hello.a11y.slate -- target/debug/examples/hello --break contrast
```

| `--break` | What it gets wrong |
| --- | --- |
| `label` | The "Clicked" button has no label |
| `tab` | Tab never stops on the "Clicked" button |
| `order` | Tab reaches the "Clicked" button last, after the list |
| `contrast` | The "Blue" card's text is faint against it |
| `size` | The volume slider is 8 points tall, close under the pad |

`scripts/prove.sh` runs hello as it is and with each `--break`, and fails unless the clean run finds nothing and each broken one finds its own check and no other.

## Limits

- **The tree is trusted.** A control the app leaves out of its tree isn't checked, and a label in the tree passes even when it isn't what's drawn.
- **Contrast is measured, not read from the app's colours.** A gradient or picture behind text, a selection highlight that covers most of a frame, or a frame that holds more than its text can make the colour behind wrong. Very thin text whose glyphs never reach their full colour reads lower than its real contrast.
- **Bold isn't detected.** WCAG counts 14pt bold as large, and the doctor judges it by 4.5:1.
- **Only the main window is checked**, the one `GET /tree` and `GET /shot` give.
- **A Tab walk changes the app's focus.** See [Tab can't reach](#tab-cant-reach) for when it's given back.
