//! Every step a steps file takes and every line a `.slate` file has, in one
//! list: its syntax, an example, and where it runs. `slate steps` prints it,
//! the `.slate` parser names its lines from it when one doesn't read, and
//! its tests fail when a step of [`Step`](crate::steps::Step) or a row of the
//! README's step tables is missing from it.
//!
//! In a syntax, `<place>` is a node by its [selector](crate::select)
//! (`#send`, `button "Send"`), how far along one (`#volume at 30%`) or a
//! point in the window (`at 120, 40`); `<node>` is a selector; `<check>` is
//! what `expect` takes (`#send is enabled`, `count(row) == 3`); `<time>` has
//! its unit (`300ms`, `3s`); `[…]` may be left out and `a|b` is either.

use serde::Serialize;

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A step of a steps file, which a `.slate` line can also be.
    Step,
    /// A line that isn't one of the app's steps: values, recordings, a call.
    /// A steps file has the recordings and settle too.
    Statement,
    /// A `.slate` block that plays the lines inside it.
    Block,
    /// What a `.slate` file holds at its top level: tests, the app,
    /// functions and the names its tests share.
    Definition,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Step => "step",
            Kind::Statement => "statement",
            Kind::Block => "block",
            Kind::Definition => "definition",
        }
    }
}

/// Where a step runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Runs {
    /// A GPUI app on the Mac, playing the steps itself or through its server.
    Gpui,
    /// A Flutter app with `slate_flutter`, on Android.
    FlutterAndroid,
    /// A Flutter app with `slate_flutter`, on iOS: the simulator or an iPhone.
    FlutterIos,
    /// A touch the phone's OS sends, from the Mac, on an Android, simulator
    /// or iPhone connection (`slate drive --to`).
    Os,
}

impl Runs {
    /// Its name in `--json` and in a search.
    pub fn key(self) -> &'static str {
        match self {
            Runs::Gpui => "gpui",
            Runs::FlutterAndroid => "flutter-android",
            Runs::FlutterIos => "flutter-ios",
            Runs::Os => "os",
        }
    }

    /// Its name for a person.
    pub fn label(self) -> &'static str {
        match self {
            Runs::Gpui => "GPUI",
            Runs::FlutterAndroid => "Flutter Android",
            Runs::FlutterIos => "Flutter iOS",
            Runs::Os => "OS taps",
        }
    }
}

/// One step or line.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Entry {
    /// A step's key in a steps file (`long_press`), or a line's first words
    /// (`stop record`, `before each`).
    pub name: &'static str,
    pub kind: Kind,
    /// What it does, in a sentence or two.
    pub summary: &'static str,
    /// Its forms in a steps file. Empty for what only a `.slate` file has.
    pub json: &'static [&'static str],
    /// Its forms in a `.slate` file. Empty for a step it has no line for.
    pub slate: &'static [&'static str],
    /// A `.slate` line, block or file that uses it, or a steps file's step
    /// when it has no line.
    pub example: &'static str,
    pub runs: &'static [Runs],
    /// What it needs, and how it differs where it runs. Empty when nothing.
    pub note: &'static str,
}

impl Entry {
    /// The leading words of each `.slate` form: `wait for` of
    /// `wait for <check> [within <time>]`. None for a form that starts with
    /// a name of the file's own (a call).
    pub fn heads(&self) -> impl Iterator<Item = String> + '_ {
        self.slate.iter().filter_map(|form| head(form))
    }

    /// Whether every word is in its name, kind, summary, forms, example,
    /// note or where it runs, any case.
    pub fn matches(&self, words: &[impl AsRef<str>]) -> bool {
        let runs = self.runs.iter().flat_map(|runs| [runs.key(), runs.label()]);
        let text = [self.name, self.kind.name(), self.summary, self.example, self.note]
            .into_iter()
            .chain(self.json.iter().copied())
            .chain(self.slate.iter().copied())
            .chain(runs)
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase();
        words.iter().all(|word| text.contains(&word.as_ref().to_lowercase()))
    }
}

/// The leading words of a `.slate` form, before its first placeholder,
/// option or value: `double click` of `double click <place>`.
pub fn head(form: &str) -> Option<String> {
    let words: Vec<&str> = form
        .split_whitespace()
        .take_while(|word| !word.is_empty() && word.chars().all(|c| c.is_ascii_lowercase()))
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// The entry with this name.
pub fn find(name: &str) -> Option<&'static Entry> {
    ENTRIES.iter().find(|entry| entry.name == name)
}

/// The entries every word is in, in the list's order: all of them for no
/// words.
pub fn search(words: &[impl AsRef<str>]) -> Vec<&'static Entry> {
    ENTRIES.iter().filter(|entry| entry.matches(words)).collect()
}

/// What a test's line can start with, for a line that doesn't read: `a line
/// is let, click, …, or a block: for, retry, …`.
pub fn line_starts() -> String {
    let words = |kinds: &[Kind]| {
        let mut words: Vec<String> = Vec::new();
        for entry in ENTRIES.iter().filter(|entry| kinds.contains(&entry.kind)) {
            for head in entry.heads() {
                if !words.contains(&head) {
                    words.push(head);
                }
            }
        }
        words.join(", ")
    };
    format!(
        "a line is {} or a function's name and (…), or a block: {}; slate steps lists them",
        words(&[Kind::Step, Kind::Statement]),
        words(&[Kind::Block]),
    )
}

const ANY_APP: &[Runs] = &[Runs::Gpui, Runs::FlutterAndroid, Runs::FlutterIos];
const ANY_APP_AND_OS: &[Runs] = &[Runs::Gpui, Runs::FlutterAndroid, Runs::FlutterIos, Runs::Os];
const GPUI: &[Runs] = &[Runs::Gpui];
const OS: &[Runs] = &[Runs::Os];

/// Every step and line, steps first in the README's order, then the lines
/// only a `.slate` file has, its blocks and what it defines.
pub const ENTRIES: &[Entry] = &[
    Entry {
        name: "key",
        kind: Kind::Step,
        summary: "Presses keys, GPUI style (cmd-shift-p, escape, j); several separated by spaces are pressed in turn. \
                  Runs the keymap of the focused element's key contexts, then types into the focused text field.",
        json: &[r#"{"key": "cmd-k"}"#, r#"{"key": "j j k"}"#],
        slate: &["press <keys>"],
        example: "press cmd-k",
        runs: GPUI,
        note: "A Flutter app takes no keys: type its text.",
    },
    Entry {
        name: "type",
        kind: Kind::Step,
        summary: "Types text one character at a time into what has the focus; with into, focuses a node first.",
        json: &[r#"{"type": "hi"}"#],
        slate: &["type \"<text>\" [into <node>]"],
        example: "type \"hi\" into #message",
        runs: ANY_APP,
        note: "Flutter adds the text to the end of the focused field's text, with no key events.",
    },
    Entry {
        name: "click",
        kind: Kind::Step,
        summary: "Clicks a place. Optional: the button, a count of 1 to 3 for double and triple clicks, and \
                  modifiers held. The pointer stays there, so what's under it shows its hover.",
        json: &[
            r#"{"click": {"x": 10, "y": 20}}"#,
            r#"{"click": {"node": "send", "button": "right", "count": 2, "modifiers": "cmd-shift"}}"#,
            r#"{"click": {"node": "allow", "os": true}}"#,
        ],
        slate: &[
            "click <place> [with <keys>] [like a finger]",
            "double click <place>",
            "triple click <place>",
            "right click <place>",
            "middle click <place>",
            "tap <place> like a finger",
        ],
        example: "click #send",
        runs: ANY_APP_AND_OS,
        note: "On a phone a click is a tap the OS sends: the left button, no modifiers. \"os\": true (like a finger) \
               always sends it that way.",
    },
    Entry {
        name: "move",
        kind: Kind::Step,
        summary: "Moves the pointer to a point in the window, for hover.",
        json: &[r#"{"move": {"x": 10, "y": 20}}"#],
        slate: &[],
        example: r#"{"move": {"x": 10, "y": 20}}"#,
        runs: GPUI,
        note: "A .slate file says move to, the move_to step.",
    },
    Entry {
        name: "hover",
        kind: Kind::Step,
        summary: "Moves the pointer onto a place, for hover.",
        json: &[r#"{"hover": "send"}"#],
        slate: &["hover <place>"],
        example: "hover #pad",
        runs: GPUI,
        note: "",
    },
    Entry {
        name: "unhover",
        kind: Kind::Step,
        summary: "Moves the pointer off a node and out of the window, so nothing shows hovered.",
        json: &[r#"{"unhover": "send"}"#],
        slate: &["unhover <node>"],
        example: "unhover #pad",
        runs: GPUI,
        note: "",
    },
    Entry {
        name: "long_press",
        kind: Kind::Step,
        summary: "Holds the left button on a place for a while (800 ms when it doesn't say, up to 60 s), then \
                  releases it.",
        json: &[r#"{"long_press": {"node": "send"}}"#, r#"{"long_press": {"node": "send", "duration": 1000}}"#],
        slate: &["long press <place> [for <time>] [like a finger]"],
        example: "long press #pad for 1s",
        runs: ANY_APP_AND_OS,
        note: "Flutter long-presses the node through its semantics, which has no hold time.",
    },
    Entry {
        name: "scroll",
        kind: Kind::Step,
        summary: "Scrolls what's under a place by points (positive dy scrolls down the page), by wheel ticks, to an \
                  edge, or until a node is in view (up to 10 s).",
        json: &[
            r#"{"scroll": {"x": 10, "y": 20, "dy": 200}}"#,
            r#"{"scroll": {"node": "inbox", "ticks": 3}}"#,
            r#"{"scroll": {"node": "inbox", "to": "bottom"}}"#,
            r#"{"scroll": {"until": "row-40"}}"#,
        ],
        slate: &[
            "scroll <place> down|up <ticks>",
            "scroll <place> by <dx>, <dy> [like a finger]",
            "scroll <place> to top|bottom|left|right",
            "scroll [<place>] until <node> [within <time>]",
        ],
        example: "scroll #rows down 2",
        runs: ANY_APP_AND_OS,
        note: "Flutter scrolls over a node a page at a time; at a point, only as a swipe the OS sends.",
    },
    Entry {
        name: "drag",
        kind: Kind::Step,
        summary: "Presses the left button at one place, moves the pointer to another (or by an offset) with it held \
                  and releases it there. Optional: moves (1 to 100), duration, modifiers held.",
        json: &[
            r#"{"drag": {"from": {"x": 10, "y": 20}, "to": {"x": 200, "y": 20}}}"#,
            r#"{"drag": {"from": "chip", "by": {"x": 40, "y": 0}}}"#,
        ],
        slate: &[
            "drag <place> to <place> [over <time>] [with <keys>] [like a finger]",
            "drag <place> by <dx>, <dy> [over <time>] [with <keys>] [like a finger]",
        ],
        example: "drag #chip to #bin",
        runs: ANY_APP_AND_OS,
        note: "On a phone a drag is a swipe the OS sends, with no modifiers.",
    },
    Entry {
        name: "press_at",
        kind: Kind::Step,
        summary: "Presses the left button on a place and holds it, so the steps after it see the app mid-drag, until \
                  a release.",
        json: &[r#"{"press_at": {"node": "card"}}"#],
        slate: &["press <place> [with <keys>]"],
        example: "press #card",
        runs: ANY_APP,
        note: "press with a place after it holds the button; with keys after it, it presses keys. Flutter holds a \
               touch, with no modifiers.",
    },
    Entry {
        name: "move_to",
        kind: Kind::Step,
        summary: "Moves the pointer to a place: with the button held from a press, a drag's moves (moves, duration); \
                  with nothing held, a move for hover.",
        json: &[r#"{"move_to": {"node": "bin"}}"#, r#"{"move_to": {"node": "bin", "moves": 10, "duration": 300}}"#],
        slate: &["move to <place> [over <time>]"],
        example: "move to #bin over 300ms",
        runs: ANY_APP,
        note: "Flutter moves only with a press held.",
    },
    Entry {
        name: "release",
        kind: Kind::Step,
        summary: "Lets go of the button a press holds, where the pointer is. A test that ends with it held lets go, \
                  with a warning.",
        json: &[r#"{"release": {}}"#],
        slate: &["release"],
        example: "release",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "drop",
        kind: Kind::Step,
        summary: "Drops files on a place as if dragged in from the Finder. Paths are from the test file's folder, \
                  and must exist.",
        json: &[r#"{"drop": {"paths": ["notes.md"], "node": "attachments"}}"#],
        slate: &["drop \"<file>\"[, \"<file>\"…] on <place>"],
        example: "drop \"a.md\", \"b.txt\" on #files",
        runs: GPUI,
        note: "Only on GPUI's view, not a native one laid over it.",
    },
    Entry {
        name: "menu",
        kind: Kind::Step,
        summary: "Chooses an item in the app's menu bar by its menus' titles and its own, > between them. Fails when \
                  it's disabled or isn't there.",
        json: &[r#"{"menu": "View > Hide Sidebar"}"#],
        slate: &["menu \"<menu> > <item>\""],
        example: "menu \"View > Hide Sidebar\"",
        runs: GPUI,
        note: "",
    },
    Entry {
        name: "menus",
        kind: Kind::Step,
        summary: "Saves the menu bar as it would show now as <out>/<name>.json: titles, shortcuts, enabled, checked \
                  and submenus.",
        json: &[r#"{"menus": "bar"}"#],
        slate: &["menus \"<name>\""],
        example: "menus \"bar\"",
        runs: GPUI,
        note: "",
    },
    Entry {
        name: "wait",
        kind: Kind::Step,
        summary: "Waits a while, for animations or loading.",
        json: &[r#"{"wait": 500}"#],
        slate: &["wait <time>"],
        example: "wait 300ms",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "resize",
        kind: Kind::Step,
        summary: "Resizes the window, in points, stopping at the app's own minimum size.",
        json: &[r#"{"resize": "1024x700"}"#],
        slate: &["resize <width>x<height>"],
        example: "resize 1024x700",
        runs: GPUI,
        note: "",
    },
    Entry {
        name: "shot",
        kind: Kind::Step,
        summary: "Saves the window as <out>/<name>.png, in points.",
        json: &[r#"{"shot": "name"}"#],
        slate: &["shot \"<name>\""],
        example: "shot \"after\"",
        runs: ANY_APP,
        note: "Shot, menus, tree and compare names are unique among them all.",
    },
    Entry {
        name: "tree",
        kind: Kind::Step,
        summary: "Saves the window's accessibility tree as <out>/<name>.json.",
        json: &[r#"{"tree": "name"}"#],
        slate: &["tree \"<name>\""],
        example: "tree \"after\"",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "compare",
        kind: Kind::Step,
        summary: "Compares the window, or one node, with its saved picture, its baseline. Optional: a tolerance per \
                  pixel, the percent of pixels allowed to differ, and nodes masked out.",
        json: &[
            r#"{"compare": "home"}"#,
            r#"{"compare": {"name": "card", "node": "profile", "tolerance": 8, "allow_percent": 0.5, "mask": ["clock"]}}"#,
        ],
        slate: &["compare \"<name>\" [of <node>] [tolerance <n>] [allow <percent>%] [mask <node>]…"],
        example: "compare \"home\" of #card tolerance 8 allow 0.5% mask #clock",
        runs: ANY_APP,
        note: "Only over the app's server: not in an app that plays its steps itself.",
    },
    Entry {
        name: "press",
        kind: Kind::Step,
        summary: "Presses a node the way VoiceOver does, so its click or tap handler runs, without the pointer. \
                  Fails when it can't be pressed or is out of the window's view.",
        json: &[r#"{"press": "send"}"#, r#"{"press": {"role": "button", "label": "Send"}}"#],
        slate: &["tap <node>"],
        example: "tap #clicker",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "focus",
        kind: Kind::Step,
        summary: "Moves the keyboard focus to a node. Fails when it can't take focus.",
        json: &[r#"{"focus": "search"}"#],
        slate: &["focus <node>"],
        example: "focus #message",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "clear",
        kind: Kind::Step,
        summary: "Empties a text field.",
        json: &[r#"{"clear": "search"}"#],
        slate: &["clear <node>"],
        example: "clear #message",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "set_value",
        kind: Kind::Step,
        summary: "Gives a node a value, text or a number: through accessibility when the node takes one, else for \
                  text by focusing it, selecting all and typing over it. Fails unless the node shows it after.",
        json: &[r#"{"set_value": {"node": "volume", "value": 40}}"#],
        slate: &["set <node> to <value>"],
        example: "set #volume to 40",
        runs: ANY_APP,
        note: "Flutter sets only a text field's text.",
    },
    Entry {
        name: "choose",
        kind: Kind::Step,
        summary: "Opens a popup or dropdown, waits for an option to show (up to 10 s) and chooses it. Without a node \
                  to open, it chooses in a popup that's already open.",
        json: &[r#"{"choose": {"node": "fruit", "option": {"role": "menu item", "label": "Pear"}}}"#],
        slate: &["choose <node> [from <node>] [within <time>]"],
        example: "choose menuitem \"Pear\" from #fruit within 2s",
        runs: GPUI,
        note: "",
    },
    Entry {
        name: "until",
        kind: Kind::Step,
        summary: "Waits until a node is in the tree, or a check on it holds, looking every 250 ms up to 10 s or its \
                  timeout. When it runs out, it fails with what it saw last.",
        json: &[r#"{"until": "results"}"#, r#"{"until": {"node": "send", "is": "enabled", "timeout": 2000}}"#],
        slate: &["wait for <check> [within <time>]"],
        example: "wait for #results within 3s",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "idle",
        kind: Kind::Step,
        summary: "Waits until the app has settled: nothing left to draw or animate, no node busy, nothing it marked \
                  as loading. Up to 10 s or its timeout; then it fails naming what was still busy.",
        json: &[r#"{"idle": {}}"#, r#"{"idle": {"timeout": 3000}}"#],
        slate: &["wait for idle [within <time>]"],
        example: "wait for idle within 3s",
        runs: ANY_APP,
        note: "Needs a server that says when the app is idle: one built with this slate or slate_flutter.",
    },
    Entry {
        name: "expect",
        kind: Kind::Step,
        summary: "Checks a node, or a condition on values, once, now. Fails with what it saw instead.",
        json: &[r#"{"expect": {"node": "send", "is": "enabled"}}"#],
        slate: &["expect <check>"],
        example: "expect #send is enabled",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "wait_for_window",
        kind: Kind::Step,
        summary: "Waits until a window with that title or id is open, or with gone (to close) closed, up to 10 s \
                  or its timeout. When it runs out, it lists the windows that are open.",
        json: &[
            r#"{"wait_for_window": "Accounts"}"#,
            r#"{"wait_for_window": {"window": "Accounts", "gone": true, "timeout": 3000}}"#,
        ],
        slate: &["wait for window \"<title>\" [to close] [within <time>]"],
        example: "wait for window \"Accounts\" within 3s",
        runs: GPUI,
        note: "Needs a server that names windows; a Flutter app drives one window.",
    },
    Entry {
        name: "close_window",
        kind: Kind::Step,
        summary: "Closes the window the in window block it's in names, or the one it names by its title or id.",
        json: &[r#"{"close_window": {}}"#, r#"{"close_window": {"window": "Accounts"}}"#],
        slate: &["close window [\"<title>\"]"],
        example: "close window \"Accounts\"",
        runs: GPUI,
        note: "Needs a server that names windows; a Flutter app drives one window.",
    },
    Entry {
        name: "back",
        kind: Kind::Step,
        summary: "Presses the phone's Back button. On iOS, which has none, it swipes in from the left edge.",
        json: &[r#""back""#],
        slate: &["back"],
        example: "back",
        runs: OS,
        note: "Only on an Android, simulator or iPhone connection, with slate drive --to.",
    },
    Entry {
        name: "home",
        kind: Kind::Step,
        summary: "Presses the phone's Home button.",
        json: &[r#""home""#],
        slate: &["home"],
        example: "home",
        runs: OS,
        note: "Only on an Android, simulator or iPhone connection, with slate drive --to.",
    },
    Entry {
        name: "tap_os",
        kind: Kind::Step,
        summary: "Taps something the phone's OS draws, which the app's tree never has, such as a permission prompt's \
                  button, found by its label on the OS's own screen. Waits up to 10 s or its timeout for it.",
        json: &[r#"{"tap_os": "Allow"}"#, r#"{"tap_os": {"label": "Allow", "timeout": 5000}}"#],
        slate: &["tap os \"<label>\" [within <time>]"],
        example: "tap os \"Allow\" within 5s",
        runs: OS,
        note: "Only on an Android, simulator or iPhone connection, with slate drive --to.",
    },
    Entry {
        name: "accessibility",
        kind: Kind::Step,
        summary: "Runs slate doctor accessibility's checks on the screen and fails on what they find: no label, out \
                  of Tab's reach, Tab against the reading order, faint text, small targets.",
        json: &[r#"{"accessibility": {}}"#, r#"{"accessibility": {"skip": "a11y.skip"}}"#],
        slate: &["check accessibility [skip \"<file>\"]"],
        example: "check accessibility skip \"a11y.skip\"",
        runs: ANY_APP,
        note: "Only over the app's server: not in an app that plays its steps itself. The Tab checks need keys, so a Flutter app gets the rest.",
    },
    Entry {
        name: "let",
        kind: Kind::Statement,
        summary: "Names a value for the lines after it: data, a node's text, a command's output, a request's reply.",
        json: &[],
        slate: &["let <name> = <value>"],
        example: "let total = count(row in #inbox)",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "log",
        kind: Kind::Statement,
        summary: "Writes a value into the report.",
        json: &[],
        slate: &["log <value>"],
        example: "log count(row in #inbox)",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "save",
        kind: Kind::Statement,
        summary: "Writes a value into a file of the run's folder: .json, .csv or .txt.",
        json: &[],
        slate: &["save <value> to \"<file>\""],
        example: "save [1, 2] to \"rows.json\"",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "assume",
        kind: Kind::Statement,
        summary: "Checks a condition on values; when it doesn't hold, the test stops as an error, not a failure.",
        json: &[],
        slate: &["assume <condition>"],
        example: "assume 1 + 1 == 2",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "record",
        kind: Kind::Statement,
        summary: "Starts recording the app, saved as <name>.gif or .mp4 next to the test's shots. One left running stops at the end of the test.",
        json: &[r#"{"record": "typing"}"#, r#"{"record": {"name": "typing", "format": "gif"}}"#],
        slate: &["record \"<name>\" [as gif|mp4]"],
        example: "record \"typing\" as gif",
        runs: ANY_APP,
        note: "Needs the app's server; mp4 needs ffmpeg on the PATH.",
    },
    Entry {
        name: "stop record",
        kind: Kind::Statement,
        summary: "Stops a recording and saves it.",
        json: &[r#"{"stop_record": "typing"}"#],
        slate: &["stop record \"<name>\""],
        example: "record \"typing\" as gif\nstop record \"typing\"",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "settle",
        kind: Kind::Statement,
        summary: "Whether each step that acts waits for the app to be idle after it, for the rest of the test.",
        json: &[r#"{"settle": false}"#],
        slate: &["settle off|on"],
        example: "settle off",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "return",
        kind: Kind::Statement,
        summary: "Ends a function, giving a value or none.",
        json: &[],
        slate: &["return [<value>]"],
        example: "fn add(a, b) {\n  return a + b\n}",
        runs: ANY_APP,
        note: "Only in a fn.",
    },
    Entry {
        name: "call",
        kind: Kind::Statement,
        summary: "Plays a function's lines, its parameters given in order; one with a default can be left out.",
        json: &[],
        slate: &["<function>(<value>, …)"],
        example: "fn write_to(who) {\n  type who into #to\n}\n\ntest \"t\" {\n  write_to(\"ann\")\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "for",
        kind: Kind::Block,
        summary: "Plays its lines once for each item of a list, each whole number of a range, or each node a \
                  selector matches.",
        json: &[],
        slate: &["for <name> in <list> {", "for <name> in <from>..<to> {", "for <name> in <node> {"],
        example: "for who in [\"ann\", \"bob\"] {\n  type who into #to\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "retry",
        kind: Kind::Block,
        summary: "Plays its lines again, up to so many more times, until they pass. Each try that fails is a warning.",
        json: &[],
        slate: &["retry <n> times {"],
        example: "retry 3 times {\n  tap #refresh\n  expect #fresh\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "timeout",
        kind: Kind::Block,
        summary: "Fails the test when its lines take longer than the time; a line ending timeout <time> is a block of \
                  that one line.",
        json: &[],
        slate: &["timeout <time> {"],
        example: "timeout 5s {\n  tap #send\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "on error",
        kind: Kind::Block,
        summary: "Plays its lines only when a line of the block it's in, or the test, fails; the test still fails.",
        json: &[],
        slate: &["on error {"],
        example: "on error {\n  shot \"failed\"\n}",
        runs: ANY_APP,
        note: "One to a block.",
    },
    Entry {
        name: "precondition",
        kind: Kind::Block,
        summary: "Plays check; only when it fails, setup, then check again, which must pass.",
        json: &[],
        slate: &["precondition {"],
        example: "precondition {\n  check {\n    expect #signed-in\n  }\n  setup {\n    tap #sign-in\n  }\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "if",
        kind: Kind::Block,
        summary: "Plays the lines of the first branch whose check or condition holds, or the else's.",
        json: &[],
        slate: &["if <check> [within <time>] {", "} else if <check> {", "} else {"],
        example: "if #banner is visible within 2s {\n  tap #close\n} else {\n  shot \"quiet\"\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "in window",
        kind: Kind::Block,
        summary: "Plays its lines in another of the app's windows, by its title or id: their selectors, checks, \
                  shots and keys are that window's.",
        json: &[r#"{"in_window": {"window": "Accounts", "steps": [{"press": "add"}]}}"#],
        slate: &["in window \"<title>\" {"],
        example: "in window \"Accounts\" {\n  tap #add\n}",
        runs: GPUI,
        note: "Needs a server that names windows.",
    },
    Entry {
        name: "test",
        kind: Kind::Definition,
        summary: "A test: its lines between the braces. Tags pick which tests run, needs says what the run's \
                  environment must provide, and for row in plays it once for each row of data.",
        json: &[],
        slate: &["test \"<name>\" [@<tag>…] [needs <name>, …] [for <row> in <value>] {"],
        example: "test \"sends\" @smoke {\n  tap #send\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "app",
        kind: Kind::Definition,
        summary: "The app the file's tests drive, as slate.toml's [app] says it, winning over it: run, size, port, \
                  shown, reuse, env, and the time and look.",
        json: &[],
        slate: &["app {"],
        example: "app {\n  run \"bin/my-app\" \"--data\" \"data\"\n  size 1280x820\n}",
        runs: ANY_APP,
        note: "One to a file.",
    },
    Entry {
        name: "import",
        kind: Kind::Definition,
        summary: "Takes in another file's functions, screens and aliases, read from this file's folder.",
        json: &[],
        slate: &["import \"<file>\""],
        example: "import \"../lib/mail.slate\"",
        runs: ANY_APP,
        note: "global.slate beside slate.toml is imported by every file.",
    },
    Entry {
        name: "alias",
        kind: Kind::Definition,
        summary: "Names a selector.",
        json: &[],
        slate: &["alias <name> = <node>"],
        example: "alias send = button \"Send\"",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "screen",
        kind: Kind::Definition,
        summary: "Names a selector with fields inside it, each looked for inside its screen's: inbox.compose.",
        json: &[],
        slate: &["screen <name>[, <name>] = <node> {"],
        example: "screen inbox = #inbox {\n  compose = button \"Compose\"\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "fn",
        kind: Kind::Definition,
        summary: "A function: lines a test plays by calling it, with parameters, some with defaults.",
        json: &[],
        slate: &["fn <name>(<param>[ = <value>], …) {"],
        example: "fn write_to(who, subject = \"Hi\") {\n  type who into #to\n  type subject into #subject\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "before all",
        kind: Kind::Definition,
        summary: "Plays on an app before the first of the file's tests it plays. A let at its top is a value every \
                  test of the file reads.",
        json: &[],
        slate: &["before all {"],
        example: "before all {\n  tap #sign-in\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "before each",
        kind: Kind::Definition,
        summary: "Plays before every test of the file.",
        json: &[],
        slate: &["before each {"],
        example: "before each {\n  tap #home\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "after each",
        kind: Kind::Definition,
        summary: "Plays after every test of the file, even one that failed; it sees the test as test.",
        json: &[],
        slate: &["after each {"],
        example: "after each {\n  shot \"end\"\n}",
        runs: ANY_APP,
        note: "",
    },
    Entry {
        name: "after all",
        kind: Kind::Definition,
        summary: "Plays on an app after the last of the file's tests it plays.",
        json: &[],
        slate: &["after all {"],
        example: "after all {\n  tap #sign-out\n}",
        runs: ANY_APP,
        note: "",
    },
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::Value;

    use super::*;
    use crate::steps::{self, Step};
    use crate::test_lang::{self, Action, Loader, Source};

    const README: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md"));

    /// A step's key in a steps file: `long_press`, `back`.
    fn key(step: &Step) -> String {
        match serde_json::to_value(step).unwrap() {
            Value::String(name) => name,
            Value::Object(map) => map.keys().next().unwrap().clone(),
            other => panic!("a step serialized as {other}"),
        }
    }

    /// Every step serde reads, from the message for one it doesn't.
    fn step_keys() -> Vec<String> {
        let error = serde_json::from_str::<Step>(r#"{"no_such_step": 1}"#).unwrap_err().to_string();
        let expected = error.split("expected one of ").nth(1).unwrap_or_else(|| panic!("{error}"));
        expected.split(", ").filter_map(|name| name.split('`').nth(1)).map(str::to_string).collect()
    }

    /// The codes in the first column of each row of the README's table with
    /// this header.
    fn table(header: &str) -> Vec<Vec<String>> {
        let mut lines = README.lines().skip_while(|line| !line.starts_with(header));
        assert!(lines.next().is_some(), "the README has no table {header}");
        lines
            .skip(1)
            .take_while(|line| line.starts_with('|'))
            .map(|row| {
                let first = row.trim_start_matches('|').split(" | ").next().unwrap();
                first.split('`').skip(1).step_by(2).map(str::to_string).collect()
            })
            .collect()
    }

    /// A `.slate` file with this line as its test's only line.
    fn in_test(line: &str) -> String {
        format!("test \"t\" {{\n{line}\n}}\n")
    }

    /// The actions of a test of this one line: two for `type "hi" into
    /// #message`, its focus and its type.
    fn actions(line: &str) -> Result<Vec<Action>, String> {
        let file = test_lang::parse(&in_test(line)).map_err(|errors| format!("{errors:?}"))?;
        let test = file.tests.into_iter().next().ok_or("no test")?;
        Ok(test.lines.into_iter().map(|line| line.action).collect())
    }

    /// The steps-file keys of the steps among these actions.
    fn keys(actions: &[Action]) -> Vec<String> {
        actions
            .iter()
            .filter_map(|action| if let Action::Step(step) = action { Some(key(step)) } else { None })
            .collect()
    }

    /// The entries with a head this code starts with, longest head first.
    fn heads_of(code: &str) -> Vec<(&'static Entry, String)> {
        let mut found: Vec<(&Entry, String)> = ENTRIES
            .iter()
            .flat_map(|entry| entry.heads().map(move |head| (entry, head)))
            .filter(|(_, head)| code == head || code.starts_with(&format!("{head} ")))
            .collect();
        found.sort_by_key(|(_, head)| std::cmp::Reverse(head.len()));
        found
    }

    /// Imports every file as an empty one.
    struct Empty;

    impl Loader for Empty {
        fn load(&mut self, _: &str, path: &str) -> Result<Source, String> {
            Ok(Source { name: path.into(), text: String::new() })
        }
    }

    #[test]
    fn every_step_has_an_entry() {
        let keys = step_keys();
        assert!(keys.len() > 30, "{keys:?}");
        for key in keys {
            let entry = find(&key).unwrap_or_else(|| panic!("the step `{key}` has no entry in the registry"));
            assert_eq!(entry.kind, Kind::Step, "{key}");
        }
    }

    #[test]
    fn every_step_entry_is_a_step() {
        let keys = step_keys();
        for entry in ENTRIES.iter().filter(|entry| entry.kind == Kind::Step) {
            assert!(keys.contains(&entry.name.to_string()), "`{}` isn't a step", entry.name);
            assert!(!entry.json.is_empty(), "`{}` has no steps-file form", entry.name);
        }
    }

    #[test]
    fn names_are_unique_and_entries_whole() {
        let mut names = BTreeSet::new();
        for entry in ENTRIES {
            assert!(names.insert(entry.name), "`{}` is in the registry twice", entry.name);
            assert!(!entry.summary.is_empty() && !entry.example.is_empty() && !entry.runs.is_empty(), "{}", entry.name);
            if entry.kind != Kind::Step {
                assert!(!entry.slate.is_empty(), "`{}` has no .slate form", entry.name);
            }
        }
    }

    #[test]
    fn each_steps_file_form_is_its_step() {
        let keys = step_keys();
        for entry in ENTRIES.iter().filter(|entry| entry.kind != Kind::Step) {
            // What slate-cli's runner reads apart from the app's steps; its
            // tests read these.
            for json in entry.json {
                let value: Value = serde_json::from_str(json).unwrap_or_else(|e| panic!("{json}: {e}"));
                let key = value.as_object().and_then(|map| map.keys().next()).unwrap_or_else(|| panic!("{json}"));
                assert!(!keys.contains(key), "{json} is a step, but `{}` isn't", entry.name);
            }
        }
        for entry in ENTRIES.iter().filter(|entry| entry.kind == Kind::Step) {
            for json in entry.json {
                let steps = steps::parse(&format!("[{json}]")).unwrap_or_else(|e| panic!("{json}: {e}"));
                assert_eq!(key(&steps[0]), entry.name, "{json}");
            }
        }
    }

    #[test]
    fn each_example_reads() {
        for entry in ENTRIES {
            let example = entry.example;
            if example.starts_with('{') || example.starts_with('"') {
                let steps = steps::parse(&format!("[{example}]")).unwrap_or_else(|e| panic!("{example}: {e}"));
                assert_eq!(key(&steps[0]), entry.name, "{example}");
                continue;
            }
            let whole = entry.kind == Kind::Definition || example.starts_with("fn ");
            let text = if whole { example.to_string() } else { in_test(example) };
            if let Err(errors) = test_lang::parse_with("t.slate", &text, None, &mut Empty) {
                panic!("the example of `{}` doesn't read: {errors:?}", entry.name);
            }
            if entry.kind == Kind::Step {
                let keys = keys(&actions(example).unwrap());
                assert!(keys.iter().any(|key| key == entry.name), "{example} is {keys:?}, not {}", entry.name);
            }
        }
    }

    #[test]
    fn each_readme_steps_file_row_has_an_entry() {
        let rows = table("| Step | What it does |");
        assert!(rows.len() > 30, "{rows:?}");
        for code in rows.iter().flatten() {
            let steps = steps::parse(&format!("[{code}]")).unwrap_or_else(|e| panic!("the README's {code}: {e}"));
            let key = key(&steps[0]);
            assert!(
                find(&key).is_some(),
                "the README's {code} is the step `{key}`, which has no entry in the registry"
            );
        }
    }

    #[test]
    fn each_readme_slate_line_has_an_entry() {
        let rows = table("| Line | Step |");
        assert!(rows.len() > 25, "{rows:?}");
        for row in rows {
            for (i, code) in row.iter().enumerate() {
                if code.starts_with('…') {
                    continue;
                }
                let code = code.replace("<check>", "#send");
                let read = actions(&code);
                // A row's later codes may be pieces of its first: `up 2`,
                // `triple click`.
                if i > 0 && read.is_err() {
                    continue;
                }
                let read = read.unwrap_or_else(|e| panic!("the README's `{code}` doesn't read: {e}"));
                let heads = heads_of(&code);
                let (entry, _) = heads.first().unwrap_or_else(|| panic!("no entry has a form `{code}` starts with"));
                assert!(matches!(entry.kind, Kind::Step | Kind::Statement), "`{code}`: {}", entry.name);
                // The step the line is: one of the entries it starts with.
                if let Some(key) = keys(&read).pop() {
                    assert!(find(&key).is_some(), "`{code}` is `{key}`, not in the registry");
                    assert!(
                        heads.iter().any(|(found, _)| found.name == key),
                        "`{code}` is `{key}`, whose entry has no .slate form it starts with"
                    );
                }
            }
        }
    }

    #[test]
    fn each_readme_block_has_an_entry() {
        let rows = table("| Block | Plays its lines |");
        assert!(rows.len() > 5, "{rows:?}");
        for code in rows.iter().flatten() {
            let heads = heads_of(code);
            let (entry, _) = heads.first().unwrap_or_else(|| panic!("the README's block `{code}` has no entry"));
            assert_eq!(entry.kind, Kind::Block, "{code}");
        }
    }

    #[test]
    fn a_line_that_doesnt_read_names_what_one_can_be() {
        let Err(errors) = test_lang::parse(&in_test("wiggle #pad")) else { panic!("wiggle read") };
        let message = errors[0].to_string();
        assert!(message.contains("`wiggle` isn't a step: a line is "), "{message}");
        for word in ["long press", "tap os", "wait for window", "stop record", "in window", "precondition"] {
            assert!(message.contains(word), "{word} isn't in {message}");
        }
    }

    #[test]
    fn heads_stop_at_the_first_placeholder() {
        assert_eq!(head("double click <place>").as_deref(), Some("double click"));
        assert_eq!(head("wait for window \"<title>\" [to close]").as_deref(), Some("wait for window"));
        assert_eq!(head("settle off|on").as_deref(), Some("settle"));
        assert_eq!(head("<function>(<value>, …)"), None);
        assert_eq!(head("} else {"), None);
    }

    #[test]
    fn search_needs_every_word() {
        let names = |words: &[&str]| search(words).iter().map(|entry| entry.name).collect::<Vec<_>>();
        assert_eq!(names(&[]).len(), ENTRIES.len());
        assert!(names(&["TAP", "os"]).contains(&"tap_os"));
        assert!(names(&["gpui"]).contains(&"menu"));
        assert!(!names(&["flutter-android"]).contains(&"menu"));
        assert!(names(&["no such words anywhere"]).is_empty());
    }
}
