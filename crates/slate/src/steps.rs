//! The steps an app plays on its own hidden window when launched with
//! `SLATE_STEPS=<file.json>`, and the record it writes back once they're
//! played. No GPUI in here, so the `slate` command can check a steps file
//! before it launches anything.
//!
//! A steps file is a JSON list. Positions are in window points, from the
//! window's top left corner (the title bar counts when the app draws under it):
//!
//! ```json
//! [
//!   { "wait": 300 },
//!   { "click": { "x": 120, "y": 160 } },
//!   { "click": "send" },
//!   { "click": { "select": "row in #inbox first", "button": "right" } },
//!   { "click": { "node": "volume", "at": 30 } },
//!   { "type": "hello" },
//!   { "clear": "search" },
//!   { "set_value": { "node": "volume", "value": 40 } },
//!   { "key": "cmd-k" },
//!   { "key": "down down enter" },
//!   { "move": { "x": 400, "y": 200 } },
//!   { "hover": "send" },
//!   { "unhover": "send" },
//!   { "long_press": { "node": "send", "duration": 1000 } },
//!   { "scroll": { "x": 400, "y": 300, "dy": 240 } },
//!   { "scroll": { "node": "inbox", "ticks": 3 } },
//!   { "scroll": { "node": "inbox", "to": "bottom" } },
//!   { "scroll": { "until": "row-40" } },
//!   { "drag": { "from": { "x": 320, "y": 400 }, "to": { "x": 480, "y": 400 } } },
//!   { "drag": { "from": "card-1", "to": { "node": "done", "at": { "y": 10 } }, "duration": 300 } },
//!   { "drag": { "from": "volume-thumb", "by": { "x": 40, "y": 0 } } },
//!   { "press_at": "card-1" },
//!   { "move_to": { "node": "done", "duration": 300 } },
//!   { "shot": "mid-drag" },
//!   { "release": {} },
//!   { "choose": { "node": "fruit", "option": { "role": "menu item", "label": "Pear" } } },
//!   { "drop": { "paths": ["notes.md"], "node": "attachments" } },
//!   { "menu": "View > Hide Sidebar" },
//!   { "menus": "menu-bar" },
//!   { "resize": "1280x820" },
//!   { "shot": "after-search" },
//!   { "until": "search-results" },
//!   { "until": { "node": "send", "is": "enabled", "timeout": 3000 } },
//!   { "idle": {} },
//!   { "idle": { "timeout": 3000 } },
//!   { "expect": { "node": "search", "text": { "contains": "inbox" } } },
//!   { "expect": { "node": { "select": "row in #inbox" }, "count": 20 } },
//!   { "press": { "role": "button", "label": "Send" } },
//!   { "press": { "select": "row in #inbox :has(#unread-dot) first" } },
//!   { "focus": "search" },
//!   { "tree": "after-send" },
//!   { "wait_for_window": "Accounts" },
//!   { "close_window": { "window": "Accounts" } }
//! ]
//! ```
//!
//! Every step that acts on a node picks it from the window's accessibility
//! tree ([`crate::tree`]) by its accessibility id, by its role and label, or
//! by a selector ([`crate::select`]), so it keeps working when the layout
//! moves. A selector that doesn't read stops the file before the app starts,
//! with the column it went wrong at. One that picks more than one node fails
//! the step and lists them, unless it says which with `first`, `last` or
//! `nth`.
//!
//! A pointer step (`click`, `hover`, `long_press`, `scroll`, `drag`, `drop`,
//! `press_at`, `move_to`) lands on a [`Place`]: a point (`{"x": 10, "y": 20}`), the middle of a node
//! (`"send"`, `{"select": "…"}`), or a point in a node (`{"node": "volume",
//! "at": 30}`, see [`At`]).
//!
//! `press_at`, `move_to` and `release` are a drag in stages: the button goes
//! down on a place and stays down, each `move_to` moves the pointer with it
//! held, and `release` lets it go where the pointer is. Steps between them
//! (a `shot`, an `expect`) see the app mid-drag. A drive that ends with the
//! button still down lets it go.
//!
//! Clicks, drags and hovers over a native view the app laid over its GPUI
//! view (a `wry` WKWebView) go to that view as AppKit events, and keys and
//! typing go to it while it has the keyboard, the way they would for a person.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::time::Duration;

use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::check::{Check, Condition, Miss};
use crate::protocol::{Shot, Size};
use crate::tree::{Frame, Target};

/// The record of a drive the app writes into `SLATE_OUT` once it has played
/// the steps (or stopped at one that failed), just before it quits.
pub const DRIVE_FILE: &str = "drive.json";

/// The pause after a step, for the app to handle it and draw: after each
/// step that doesn't act, and after one that acts where the app can't say
/// when it's idle. It's also how often a wait looks again.
pub const SETTLE: Duration = Duration::from_millis(50);

/// The most a step that acts waits for the app to be idle after it, in
/// milliseconds, before the next step plays anyway: the app may show a
/// spinner for good, and the step did what it does.
pub const SETTLE_TIMEOUT: u64 = 2000;

/// How a step that goes to the OS ends in messages and in the `.slate`
/// language: `click #allow like a finger`.
pub const LIKE_A_FINGER: &str = "like a finger";

/// One thing to do to the window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// Keystrokes in GPUI's keybinding syntax, separated by spaces:
    /// `"cmd-k"`, `"j"`, `"shift-tab enter"`. Each goes through the app's
    /// keymap first, the way a key press does, and is typed into the focused
    /// text field when nothing handles it.
    Key(String),
    /// Text typed into the focused element one character at a time, as if from
    /// the keyboard. Characters bound to actions (a `j` in a list) run them.
    Type(String),
    /// A mouse click (press and release) on a place: a double or triple
    /// click with `count`, a right click with `button`.
    Click(Click),
    /// The mouse moving to a point in the window, for hover states.
    Move(Point),
    /// The mouse moving onto a place, for hover states.
    Hover(Place),
    /// The mouse leaving a node, out of the window, so nothing is hovered.
    Unhover(Target),
    /// The left button held down on a place for a while, then released.
    LongPress(LongPress),
    /// A scroll wheel turn over a place, by points or wheel ticks, to an
    /// edge, or until a node is in view.
    Scroll(Scroll),
    /// The left button pressed at one place, the pointer moved to another
    /// (or by an offset) with it held, then released there.
    Drag(Drag),
    /// The left button pressed on a place and held down until a `release`
    /// step lets it go: the start of a drag in stages.
    PressAt(PressAt),
    /// The pointer moving to a place: with the button held from a
    /// `press_at`, a drag's moves; else onto it, as `hover` does.
    MoveTo(MoveTo),
    /// The button a `press_at` holds down, let go where the pointer is:
    /// `{"release": {}}`. Fails when nothing is held.
    Release(Release),
    /// Empties a text field: its text selected and deleted.
    Clear(Target),
    /// Sets a node's value, through accessibility when the node takes one
    /// (a slider), else by replacing a text field's text.
    SetValue(SetValue),
    /// Opens a popup or dropdown and chooses an option in it, both by node.
    Choose(Choose),
    /// Files dropped onto the window from outside, as from the Finder.
    Drop(FileDrop),
    /// Chooses an item in the app's menu bar, by its menus' titles and its
    /// own: `"View > Hide Sidebar"`. Fails when it's disabled.
    Menu(String),
    /// Saves the app's menu bar as it would show now (titles, shortcuts,
    /// checkmarks, disabled items) as `<name>.json`.
    Menus(String),
    /// A pause in milliseconds, for the app to load or animate.
    Wait(u64),
    /// The window's new content size in points, `"WIDTHxHEIGHT"`.
    Resize(Size),
    /// A PNG of the window as it is now, saved as `<name>.png`.
    Shot(String),
    /// The window's accessibility tree as it is now, saved as `<name>.json`.
    Tree(String),
    /// The window, or one node in it, against its saved picture. The `slate`
    /// command does the comparing, over the app's server.
    Compare(Compare),
    /// Presses a node the way VoiceOver does (its click handler runs). Fails
    /// when the node can't be pressed.
    Press(Target),
    /// Moves the keyboard focus to a node. Fails when it can't take focus.
    Focus(Target),
    /// Checks a node once, the moment the step comes: that it's there,
    /// enabled, holds some text, and so on ([`crate::check`]). Fails with
    /// what it saw instead.
    Expect(Check),
    /// Waits until a node is in the tree, or until a check on it holds,
    /// looking every [`POLL`] and drawing a frame before each look.
    Until(Until),
    /// Waits until the window is idle: nothing left to draw or animate, no
    /// node marked busy, nothing the app marked as loading
    /// ([`crate::idle`]). Fails naming what's still busy when it runs out.
    Idle(Idle),
    /// The phone's Back button, pressed by the OS: `"back"`. Needs a phone
    /// connection (`slate drive --to`).
    Back,
    /// The phone's Home button, pressed by the OS: `"home"`. Needs a phone
    /// connection (`slate drive --to`).
    Home,
    /// Taps something the phone's OS draws, found by its label on the OS's
    /// own screen, not in the app's tree: a permission prompt's `Allow`, a
    /// system dialog's button. `{"tap_os": "Allow"}`, or `{"tap_os":
    /// {"label": "Allow", "timeout": 5000}}`. Needs a phone connection
    /// (`slate drive --to`).
    TapOs(OsTap),
    /// Checks the screen as `slate doctor accessibility` does and fails on
    /// what it finds: `{"accessibility": {}}`, or with a skip file,
    /// `{"accessibility": {"skip": "a11y.skip"}}`. The `slate` command does
    /// the checking, over the app's server.
    Accessibility(Accessibility),
    /// Waits until a window is open, named by its title or id, or with
    /// `gone` until it's closed: `{"wait_for_window": "Accounts"}`, or
    /// `{"wait_for_window": {"window": "Accounts", "gone": true, "timeout":
    /// 3000}}`. Needs a server that names windows ([`crate::wire::Info::windows`]).
    WaitForWindow(WaitWindow),
    /// Closes a window the way its close button does: the one the steps are
    /// in (`{"close_window": {}}`), or one by its title or id
    /// (`{"close_window": {"window": "Accounts"}}`).
    CloseWindow(CloseWindow),
}

/// A `wait_for_window` step.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct WaitWindow {
    /// The window's title, or its id from `GET /tree`'s `windows`.
    pub window: String,
    /// Wait until no window is that one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub gone: bool,
    /// Milliseconds to wait at most, [`UNTIL_TIMEOUT`] when it doesn't say.
    pub timeout: u64,
}

impl WaitWindow {
    pub fn new(window: impl Into<String>) -> Self {
        Self { window: window.into(), gone: false, timeout: UNTIL_TIMEOUT }
    }
}

impl<'de> Deserialize<'de> for WaitWindow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Form {
            window: String,
            #[serde(default)]
            gone: bool,
            #[serde(default = "until_timeout")]
            timeout: u64,
        }

        match Value::deserialize(deserializer)? {
            Value::String(window) => Ok(WaitWindow::new(window)),
            value @ Value::Object(_) => {
                let Form { window, gone, timeout } = serde_json::from_value(value).map_err(D::Error::custom)?;
                Ok(WaitWindow { window, gone, timeout })
            }
            _ => Err(D::Error::custom(
                "wait_for_window takes a window's title, or {\"window\": …, \"gone\": …, \"timeout\": …}",
            )),
        }
    }
}

/// A `close_window` step: `{}` for the window the steps are in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloseWindow {
    /// The window's title or id; none for the window the steps are in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
}

/// An `idle` step: `{"idle": {}}`, or `{"idle": {"timeout": 3000}}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Idle {
    /// Milliseconds to wait at most, [`UNTIL_TIMEOUT`] when it doesn't say.
    #[serde(default = "until_timeout")]
    pub timeout: u64,
}

impl Default for Idle {
    fn default() -> Self {
        Self { timeout: UNTIL_TIMEOUT }
    }
}

/// The longest an `idle` step waits, as long as an app's server waits.
pub const MAX_IDLE_TIMEOUT: u64 = 120_000;

/// An `accessibility` step.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Accessibility {
    /// A file of what not to check, named from the test file's folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip: Option<String>,
}

/// A `tap_os` step: waits up to `timeout` for `label` on the OS's screen,
/// lets it settle for [`OS_SETTLE`], and taps its middle.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OsTap {
    /// The label the OS gives it, matched whole but in any case: `Allow`
    /// finds `ALLOW` and not `Don't Allow`.
    pub label: String,
    /// Milliseconds to wait for it at most.
    pub timeout: u64,
}

/// How long a `tap_os` step lets what it found settle before it taps: a
/// prompt that's still sliding in takes the tap somewhere else.
pub const OS_SETTLE: Duration = Duration::from_millis(1000);

impl OsTap {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), timeout: UNTIL_TIMEOUT }
    }
}

impl<'de> Deserialize<'de> for OsTap {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Form {
            label: String,
            #[serde(default = "until_timeout")]
            timeout: u64,
        }

        match Value::deserialize(deserializer)? {
            Value::String(label) => Ok(OsTap::new(label)),
            value @ Value::Object(_) => {
                let Form { label, timeout } = serde_json::from_value(value).map_err(D::Error::custom)?;
                Ok(OsTap { label, timeout })
            }
            _ => Err(D::Error::custom("tap_os takes a label, or {\"label\": …, \"timeout\": …}")),
        }
    }
}

/// A `compare` step: `{"compare": "home"}`, or `{"compare": {"name": "card",
/// "node": "profile", "tolerance": 8, "allow_percent": 0.5, "mask": ["clock"]}}`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Compare {
    /// The baseline's name, and the name of the shot it saves.
    pub name: String,
    /// Compares only this node's frame, instead of the whole window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub node: Option<Target>,
    /// How far a pixel's red, green, blue or alpha may be from the
    /// baseline's, of 255, before the pixel counts as different.
    pub tolerance: u8,
    /// How many of the pixels, in percent, may be different.
    pub allow_percent: f32,
    /// Nodes left out of the comparison (a clock, an avatar): every node
    /// each one matches.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub mask: Vec<Target>,
}

/// The `tolerance` of a `compare` step that doesn't say: enough for the
/// noise of scaling a shot from device pixels to points.
pub const TOLERANCE: u8 = 8;

fn tolerance() -> u8 {
    TOLERANCE
}

impl Compare {
    /// Compares the whole window with the baseline called `name`.
    pub fn window(name: impl Into<String>) -> Self {
        Self { name: name.into(), node: None, tolerance: TOLERANCE, allow_percent: 0., mask: Vec::new() }
    }

    fn check(&self) -> Result<(), String> {
        check_shot_name(&self.name)?;
        self.node.iter().chain(&self.mask).try_for_each(Target::check)?;
        if !(0.0..=100.).contains(&self.allow_percent) {
            return Err(format!("allow_percent {} should be 0 to 100", self.allow_percent));
        }
        Ok(())
    }
}

impl<'de> Deserialize<'de> for Compare {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Form {
            name: String,
            #[serde(default)]
            node: Option<Target>,
            #[serde(default = "tolerance")]
            tolerance: u8,
            #[serde(default)]
            allow_percent: f32,
            #[serde(default)]
            mask: Vec<Target>,
        }

        match Value::deserialize(deserializer)? {
            Value::String(name) => Ok(Compare::window(name)),
            value @ Value::Object(_) => {
                let Form { name, node, tolerance, allow_percent, mask } =
                    serde_json::from_value(value).map_err(D::Error::custom)?;
                Ok(Compare { name, node, tolerance, allow_percent, mask })
            }
            _ => Err(D::Error::custom("compare takes a name, or {\"name\": …, \"node\": …, \"mask\": […]}")),
        }
    }
}

/// An `until` step: the node to wait for, what should hold for it (by
/// default that it's there), and for how long at most. Written as a check
/// ([`crate::check`]) with a `timeout` beside it:
/// `{"until": "send"}`, `{"until": {"node": "send", "is": "enabled",
/// "timeout": 2000}}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Until {
    pub node: Target,
    pub condition: Condition,
    /// Milliseconds to wait at most.
    pub timeout: u64,
}

/// How long an `until` or `choose` step waits when it doesn't say.
pub const UNTIL_TIMEOUT: u64 = 10_000;

/// How often an `until` step looks at the tree again, drawing a frame first.
pub const POLL: Duration = Duration::from_millis(250);

fn until_timeout() -> u64 {
    UNTIL_TIMEOUT
}

impl Until {
    /// Waits for some node to be `node`.
    pub fn exists(node: Target, timeout: u64) -> Self {
        Self { node, condition: Condition::Exists, timeout }
    }

    /// What it waits for, as a check.
    pub fn check(&self) -> Check {
        Check { node: self.node.clone(), condition: self.condition.clone() }
    }

    /// Whether it holds in `tree` yet, and if not, what it saw instead.
    pub fn evaluate(&self, tree: &crate::tree::Tree) -> Result<(), Miss> {
        self.condition.evaluate(&self.node, tree)
    }
}

impl<'de> Deserialize<'de> for Until {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (check, options) =
            Check::read(Value::deserialize(deserializer)?, &["timeout"]).map_err(D::Error::custom)?;
        let timeout = match options.get("timeout") {
            None => UNTIL_TIMEOUT,
            Some(ms) => ms.as_u64().ok_or_else(|| D::Error::custom(format!("timeout {ms} isn't milliseconds")))?,
        };
        Ok(Until { node: check.node, condition: check.condition, timeout })
    }
}

impl Serialize for Until {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let options = Map::from_iter([("timeout".to_owned(), Value::from(self.timeout))]);
        self.check().write(options).serialize(serializer)
    }
}

/// A point in the window, in points from its top left corner.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// Where a pointer step lands: a point in the window (`{"x": 10, "y": 20}`),
/// the middle of a node (`"send"`, `{"select": "…"}`, `{"role": …}`), or a
/// point in a node (`{"node": "volume", "at": 30}`).
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    Point(Point),
    Node { node: Target, at: Option<At> },
}

const PLACE_NEEDS: &str = "needs x and y, or a node";

impl Place {
    /// The middle of a node.
    pub fn node(node: Target) -> Self {
        Place::Node { node, at: None }
    }

    /// The node it lands on, if it's one.
    pub fn target(&self) -> Option<&Target> {
        match self {
            Place::Point(_) => None,
            Place::Node { node, .. } => Some(node),
        }
    }

    fn check(&self) -> Result<(), String> {
        match self {
            Place::Point(point) if !(point.x.is_finite() && point.y.is_finite()) => {
                Err("the point isn't a number".into())
            }
            Place::Point(_) => Ok(()),
            Place::Node { node, at } => {
                node.check()?;
                at.map(At::check).transpose().map(drop)
            }
        }
    }

    /// How it reads in messages: `120,160`, `"send"`, `"volume" at 30%`.
    pub fn describe(&self) -> String {
        match self {
            Place::Point(point) => format!("{},{}", point.x, point.y),
            Place::Node { node, at: None } => node.describe(),
            Place::Node { node, at: Some(at) } => format!("{} at {}", node.describe(), at.describe()),
        }
    }

    /// Reads a place by its shape, so a form that doesn't read says what's
    /// wrong with it instead of matching none.
    fn read(value: Value) -> Result<Self, String> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct NodeForm {
            node: Target,
            #[serde(default)]
            at: Option<At>,
        }

        let has = |key: &str| value.as_object().is_some_and(|form| form.contains_key(key));
        let point = has("x") || has("y");
        if has("node") && point {
            return Err("a node or a point (x and y), not both".into());
        }
        if has("node") {
            let NodeForm { node, at } = serde_json::from_value(value).map_err(|error| error.to_string())?;
            return Ok(Place::Node { node, at });
        }
        if point {
            if !(has("x") && has("y")) {
                return Err(PLACE_NEEDS.into());
            }
            return serde_json::from_value(value).map(Place::Point).map_err(|error| error.to_string());
        }
        if has("at") {
            return Err("a point in a node is {\"node\": …, \"at\": …}".into());
        }
        match value {
            Value::String(_) | Value::Object(_) => {
                serde_json::from_value(value).map(Place::node).map_err(|error| error.to_string())
            }
            _ => Err(format!("{PLACE_NEEDS}: {{\"x\": 10, \"y\": 20}}, \"send\" or {{\"node\": \"send\"}}")),
        }
    }

    fn write(&self, form: &mut Map<String, Value>) {
        match self {
            Place::Point(point) => {
                form.insert("x".into(), point.x.into());
                form.insert("y".into(), point.y.into());
            }
            Place::Node { node, at } => {
                form.insert("node".into(), serde_json::to_value(node).unwrap_or_default());
                if let Some(at) = at {
                    form.insert("at".into(), serde_json::to_value(at).unwrap_or_default());
                }
            }
        }
    }
}

impl<'de> Deserialize<'de> for Place {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Place::read(Value::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

impl Serialize for Place {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut form = Map::new();
        self.write(&mut form);
        form.serialize(serializer)
    }
}

/// A point in a node, in percent of its frame: `{"x": 25, "y": 50}` from its
/// top left (either one left out is 50, the middle), or one number, how far
/// along its longer side, which is how far along a slider is: from the left
/// of a wide node, from the bottom of a tall one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum At {
    Along(f32),
    Point { x: f32, y: f32 },
}

impl At {
    fn check(self) -> Result<(), String> {
        let (x, y) = match self {
            At::Along(along) => (along, 50.),
            At::Point { x, y } => (x, y),
        };
        if [x, y].iter().all(|percent| (0.0..=100.).contains(percent)) {
            Ok(())
        } else {
            Err(format!("at {} should be percents, 0 to 100", self.describe()))
        }
    }

    fn describe(self) -> String {
        match self {
            At::Along(along) => format!("{along}%"),
            At::Point { x, y } => format!("{x}%,{y}%"),
        }
    }

    /// The point in `frame` it means, kept inside the frame so the far edge
    /// (100%) still lands on the node.
    pub fn point(self, frame: &Frame) -> Point {
        let (x, y) = match self {
            At::Along(along) if frame.width >= frame.height => (along, 50.),
            At::Along(along) => (50., 100. - along),
            At::Point { x, y } => (x, y),
        };
        let inside =
            |start: f32, length: f32, percent: f32| start + (length * percent / 100.).min(length - 0.5).max(0.);
        Point { x: inside(frame.x, frame.width, x), y: inside(frame.y, frame.height, y) }
    }
}

impl<'de> Deserialize<'de> for At {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Form {
            #[serde(default = "half")]
            x: f32,
            #[serde(default = "half")]
            y: f32,
        }

        match Value::deserialize(deserializer)? {
            Value::Number(along) => Ok(At::Along(along.as_f64().unwrap_or(f64::NAN) as f32)),
            value @ Value::Object(_) => {
                let Form { x, y } = serde_json::from_value(value).map_err(D::Error::custom)?;
                Ok(At::Point { x, y })
            }
            _ => Err(D::Error::custom("at is a percent along the node (30) or a point in it ({\"x\": 25, \"y\": 50})")),
        }
    }
}

impl Serialize for At {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            At::Along(along) => along.serialize(serializer),
            At::Point { x, y } => Point { x, y }.serialize(serializer),
        }
    }
}

fn half() -> f32 {
    50.
}

/// Reads a pointer step: where it lands (`None` when it doesn't say) and the
/// step's own `options` beside it. `{"click": "send"}` is a place alone.
fn read_pointer<'de, D: Deserializer<'de>, O: DeserializeOwned>(
    deserializer: D,
    options: &[&str],
) -> Result<(Option<Place>, O), D::Error> {
    let (place, own) = match Value::deserialize(deserializer)? {
        Value::Object(mut form) => {
            let own: Map<String, Value> = options.iter().filter_map(|key| form.remove_entry(*key)).collect();
            ((!form.is_empty()).then_some(Value::Object(form)), own)
        }
        value => (Some(value), Map::new()),
    };
    let options = serde_json::from_value(Value::Object(own)).map_err(D::Error::custom)?;
    Ok((place.map(Place::read).transpose().map_err(D::Error::custom)?, options))
}

/// A pointer step as it's written: its place's fields and its own.
fn write_pointer<S: Serializer>(
    serializer: S,
    place: Option<&Place>,
    options: impl Serialize,
) -> Result<S::Ok, S::Error> {
    let mut form = match serde_json::to_value(options) {
        Ok(Value::Object(form)) => form,
        _ => Map::new(),
    };
    if let Some(place) = place {
        place.write(&mut form);
    }
    form.serialize(serializer)
}

/// A click on a place.
#[derive(Clone, Debug, PartialEq)]
pub struct Click {
    pub place: Place,
    /// `left` (the default), `right` or `middle`.
    pub button: Button,
    /// 2 for a double click, 3 for a triple click.
    pub count: u32,
    /// Modifier keys held during the click, like `"cmd"` or `"cmd-shift"`.
    pub modifiers: Option<String>,
    /// A tap by the OS, like a finger, instead of the app's own: see [`Step::os`].
    pub os: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClickOptions {
    #[serde(default)]
    button: Button,
    #[serde(default = "one")]
    count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modifiers: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    os: bool,
}

impl<'de> Deserialize<'de> for Click {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (place, ClickOptions { button, count, modifiers, os }) =
            read_pointer(deserializer, &["button", "count", "modifiers", "os"])?;
        let place = place.ok_or_else(|| D::Error::custom(format!("a click {PLACE_NEEDS}")))?;
        Ok(Click { place, button, count, modifiers, os })
    }
}

impl Serialize for Click {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let options =
            ClickOptions { button: self.button, count: self.count, modifiers: self.modifiers.clone(), os: self.os };
        write_pointer(serializer, Some(&self.place), options)
    }
}

fn is_false(value: &bool) -> bool {
    !value
}

fn one() -> u32 {
    1
}

impl Click {
    /// A left click at a point.
    pub fn at(x: f32, y: f32) -> Self {
        Self { place: Place::Point(Point { x, y }), button: Button::Left, count: 1, modifiers: None, os: false }
    }

    /// The same click, played by the OS like a finger.
    pub fn by_finger(self) -> Self {
        Self { os: true, ..self }
    }

    /// Where it clicks, once a click on a node has been given its point.
    pub fn point(&self) -> Result<Point, String> {
        match &self.place {
            Place::Point(point) => Ok(*point),
            Place::Node { .. } => Err("the click has no point".into()),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
}

/// The left button held on a place for `duration` milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct LongPress {
    pub place: Place,
    pub duration: u64,
    /// Held by the OS, like a finger: see [`Step::os`].
    pub os: bool,
}

/// How long a long press holds when it doesn't say.
pub const LONG_PRESS: u64 = 800;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LongPressOptions {
    #[serde(default = "long_press")]
    duration: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    os: bool,
}

fn long_press() -> u64 {
    LONG_PRESS
}

impl<'de> Deserialize<'de> for LongPress {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (place, LongPressOptions { duration, os }) = read_pointer(deserializer, &["duration", "os"])?;
        let place = place.ok_or_else(|| D::Error::custom(format!("a long press {PLACE_NEEDS}")))?;
        Ok(LongPress { place, duration, os })
    }
}

impl Serialize for LongPress {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        write_pointer(serializer, Some(&self.place), LongPressOptions { duration: self.duration, os: self.os })
    }
}

/// A scroll over a place: by `dx` and `dy` points, by `ticks` of the wheel,
/// `to` an edge, or `until` a node is in view.
#[derive(Clone, Debug, PartialEq)]
pub struct Scroll {
    /// What it scrolls over. A scroll `until` a node may leave it out, and
    /// scrolls the scroll area the node is in.
    pub place: Option<Place>,
    /// Points to scroll right (negative: left).
    pub dx: f32,
    /// Points to scroll down the content (negative: up).
    pub dy: f32,
    /// Wheel ticks (lines) down the content (negative: up).
    pub ticks: Option<f32>,
    /// All the way to an edge.
    pub to: Option<Edge>,
    /// Scrolls a page at a time (or `dy`/`dx`) until this node is in view.
    pub until: Option<Target>,
    /// Milliseconds a scroll `until` keeps going at most.
    pub timeout: u64,
    /// A swipe by the OS, like a finger, by `dx` and `dy`: see [`Step::os`].
    pub os: bool,
}

/// How long a scroll `until` keeps going when it doesn't say.
pub const SCROLL_TIMEOUT: u64 = 10_000;

/// An edge of a scroll area's content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScrollOptions {
    #[serde(default, skip_serializing_if = "is_zero")]
    dx: f32,
    #[serde(default, skip_serializing_if = "is_zero")]
    dy: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ticks: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    to: Option<Edge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    until: Option<Target>,
    #[serde(default = "scroll_timeout")]
    timeout: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    os: bool,
}

fn is_zero(value: &f32) -> bool {
    *value == 0.
}

fn scroll_timeout() -> u64 {
    SCROLL_TIMEOUT
}

impl<'de> Deserialize<'de> for Scroll {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (place, ScrollOptions { dx, dy, ticks, to, until, timeout, os }) =
            read_pointer(deserializer, &["dx", "dy", "ticks", "to", "until", "timeout", "os"])?;
        Ok(Scroll { place, dx, dy, ticks, to, until, timeout, os })
    }
}

impl Serialize for Scroll {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let options = ScrollOptions {
            dx: self.dx,
            dy: self.dy,
            ticks: self.ticks,
            to: self.to,
            until: self.until.clone(),
            timeout: self.timeout,
            os: self.os,
        };
        write_pointer(serializer, self.place.as_ref(), options)
    }
}

impl Scroll {
    /// A scroll by points over a point.
    pub fn at(x: f32, y: f32, dx: f32, dy: f32) -> Self {
        Scroll {
            place: Some(Place::Point(Point { x, y })),
            dx,
            dy,
            ticks: None,
            to: None,
            until: None,
            timeout: SCROLL_TIMEOUT,
            os: false,
        }
    }

    fn check(&self) -> Result<(), String> {
        if let Some(place) = &self.place {
            place.check()?;
        }
        if ![self.dx, self.dy].iter().chain(&self.ticks).all(|distance| distance.is_finite()) {
            return Err("the distance isn't a number".into());
        }
        let by = self.dx != 0. || self.dy != 0.;
        if let Some(node) = &self.until {
            node.check()?;
            if self.ticks.is_some() || self.to.is_some() {
                return Err(
                    "a scroll until a node moves by itself: give dx or dy for each turn, not ticks or to".into()
                );
            }
            if self.os {
                return Err(
                    "a scroll like a finger swipes once, by dx or dy: it can't scroll until a node shows".into()
                );
            }
            return Ok(());
        }
        if self.place.is_none() {
            return Err(format!("a scroll {PLACE_NEEDS} to scroll over"));
        }
        if self.os && !by {
            return Err("a scroll like a finger swipes by dx or dy, not ticks or to an edge".into());
        }
        match [by, self.ticks.is_some(), self.to.is_some()].iter().filter(|given| **given).count() {
            0 => Err("say how far: dx or dy, ticks, to (top, bottom, left or right) or until a node shows".into()),
            1 => Ok(()),
            _ => Err("scroll by dx and dy, by ticks or to an edge, one of them".into()),
        }
    }

    fn describe(&self) -> String {
        let said = self.say();
        if self.os { format!("{said} {LIKE_A_FINGER}") } else { said }
    }

    fn say(&self) -> String {
        let over = self.place.as_ref().map(Place::describe);
        let over = over.as_deref().unwrap_or("its scroll area");
        if let Some(node) = &self.until {
            return format!("scroll {over} until {} shows", node.describe());
        }
        if let Some(edge) = self.to {
            return format!("scroll {over} to the {}", format!("{edge:?}").to_lowercase());
        }
        if let Some(ticks) = self.ticks {
            return format!("scroll {over} {ticks} ticks");
        }
        format!("scroll {},{} at {over}", self.dx, self.dy)
    }
}

/// A drag from a place to another, or by an offset.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Drag {
    pub from: Place,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<Place>,
    /// How far it drags from `from`, instead of `to`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<Point>,
    /// How many pointer moves it takes from `from` to `to`, each drawn
    /// before the next, so drag handlers see it go.
    #[serde(default = "default_moves")]
    pub moves: u32,
    /// Milliseconds from press to release, spread over the moves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<u64>,
    /// Modifier keys held through the drag, like `"alt"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifiers: Option<String>,
    /// A swipe by the OS, like a finger, over `duration`: see [`Step::os`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub os: bool,
}

/// The pointer moves in a drag unless the step says how many.
pub const DRAG_MOVES: u32 = 10;

/// The pause between a drag's moves, for the app to draw each one.
pub const DRAG_FRAME: Duration = Duration::from_millis(16);

fn default_moves() -> u32 {
    DRAG_MOVES
}

impl Drag {
    /// A drag from one point to another.
    pub fn between(from: Point, to: Point) -> Self {
        Drag {
            from: Place::Point(from),
            to: Some(Place::Point(to)),
            by: None,
            moves: DRAG_MOVES,
            duration: None,
            modifiers: None,
            os: false,
        }
    }

    /// The pause before each move and before the release.
    pub fn frame(&self) -> Duration {
        self.duration.map_or(DRAG_FRAME, |ms| Duration::from_millis(ms) / (self.moves + 1))
    }

    fn describe(&self) -> String {
        let said = match (&self.to, self.by) {
            (Some(to), _) => format!("drag {} to {}", self.from.describe(), to.describe()),
            (None, Some(by)) => format!("drag {} by {},{}", self.from.describe(), by.x, by.y),
            (None, None) => format!("drag {}", self.from.describe()),
        };
        if self.os { format!("{said} {LIKE_A_FINGER}") } else { said }
    }
}

/// Where the pointer is after move `index` of `moves` (1 to `moves`) from
/// `from` to `to`.
pub fn drag_point(from: Point, to: Point, index: u32, moves: u32) -> Point {
    let t = index as f32 / moves as f32;
    Point { x: from.x + (to.x - from.x) * t, y: from.y + (to.y - from.y) * t }
}

/// A `press_at` step: the left button pressed on a place and held.
#[derive(Clone, Debug, PartialEq)]
pub struct PressAt {
    pub place: Place,
    /// Modifier keys held with the button, like `"alt"`, through the moves
    /// until the release.
    pub modifiers: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PressAtOptions {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    modifiers: Option<String>,
}

impl<'de> Deserialize<'de> for PressAt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (place, PressAtOptions { modifiers }) = read_pointer(deserializer, &["modifiers"])?;
        let place = place.ok_or_else(|| D::Error::custom(format!("a press_at {PLACE_NEEDS}")))?;
        Ok(PressAt { place, modifiers })
    }
}

impl Serialize for PressAt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        write_pointer(serializer, Some(&self.place), PressAtOptions { modifiers: self.modifiers.clone() })
    }
}

/// A `move_to` step: the pointer moving to a place in `moves` steps, over
/// `duration` when it says.
#[derive(Clone, Debug, PartialEq)]
pub struct MoveTo {
    pub place: Place,
    /// How many pointer moves it takes to get there with the button held,
    /// each drawn before the next, as a drag's are.
    pub moves: u32,
    /// Milliseconds the moves take, spread over them.
    pub duration: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct MoveToOptions {
    #[serde(default = "default_moves")]
    moves: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration: Option<u64>,
}

impl<'de> Deserialize<'de> for MoveTo {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (place, MoveToOptions { moves, duration }) = read_pointer(deserializer, &["moves", "duration"])?;
        let place = place.ok_or_else(|| D::Error::custom(format!("a move_to {PLACE_NEEDS}")))?;
        Ok(MoveTo { place, moves, duration })
    }
}

impl Serialize for MoveTo {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        write_pointer(serializer, Some(&self.place), MoveToOptions { moves: self.moves, duration: self.duration })
    }
}

impl MoveTo {
    /// A move to a place in [`DRAG_MOVES`] moves.
    pub fn to(place: Place) -> Self {
        MoveTo { place, moves: DRAG_MOVES, duration: None }
    }

    /// The pause after each move.
    pub fn frame(&self) -> Duration {
        self.duration.map_or(DRAG_FRAME, |ms| Duration::from_millis(ms) / self.moves.max(1))
    }
}

/// A `release` step: `{"release": {}}`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {}

/// A `set_value` step: the node, and its new value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetValue {
    pub node: Target,
    pub value: NodeValue,
}

/// A value a step gives a node: text, or a number (a slider's).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum NodeValue {
    Text(String),
    Number(f64),
}

impl NodeValue {
    /// Whether a node that says `value` has this one. Numbers match as
    /// numbers, so `40` is `"40.0"`.
    pub fn matches(&self, value: Option<&str>) -> bool {
        match self {
            NodeValue::Text(text) => value.unwrap_or_default() == text,
            NodeValue::Number(number) => value
                .and_then(|value| value.trim().parse::<f64>().ok())
                .is_some_and(|read| (read - number).abs() < 1e-6),
        }
    }
}

impl fmt::Display for NodeValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NodeValue::Text(text) => write!(f, "{text:?}"),
            NodeValue::Number(number) => write!(f, "{number}"),
        }
    }
}

/// A `choose` step: opens `node` (a popup button, a dropdown), waits for
/// `option` to show, and chooses it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choose {
    /// What opens the options. Left out when they already show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<Target>,
    pub option: Target,
    /// Milliseconds to wait for the option at most.
    #[serde(default = "until_timeout")]
    pub timeout: u64,
}

/// Files dropped onto a place in the window. Paths are from the steps
/// file's folder unless they're absolute.
#[derive(Clone, Debug, PartialEq)]
pub struct FileDrop {
    pub place: Place,
    pub paths: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileDropOptions {
    paths: Vec<String>,
}

impl<'de> Deserialize<'de> for FileDrop {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (place, FileDropOptions { paths }) = read_pointer(deserializer, &["paths"])?;
        let place = place.ok_or_else(|| D::Error::custom(format!("a drop {PLACE_NEEDS} to drop on")))?;
        Ok(FileDrop { place, paths })
    }
}

impl Serialize for FileDrop {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        write_pointer(serializer, Some(&self.place), FileDropOptions { paths: self.paths.clone() })
    }
}

/// A menu step's path: `"View > Hide Sidebar"` is `["View", "Hide Sidebar"]`.
/// A menu and at least one item in it.
pub fn menu_path(text: &str) -> Result<Vec<&str>, String> {
    let path: Vec<&str> = text.split('>').map(str::trim).collect();
    if path.len() < 2 || path.iter().any(|title| title.is_empty()) {
        return Err(format!("{text:?} should name a menu and an item in it, like \"View > Hide Sidebar\""));
    }
    Ok(path)
}

/// Modifier keys, read from `"cmd-shift"`. `cmd` is also `platform` or
/// `super`, `alt` is also `option`, and `ctrl` is also `control`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub platform: bool,
    pub function: bool,
}

impl Modifiers {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut modifiers = Self::default();
        for name in text.split(['-', '+']).map(str::trim).filter(|name| !name.is_empty()) {
            let flag = match name.to_ascii_lowercase().as_str() {
                "cmd" | "command" | "platform" | "super" => &mut modifiers.platform,
                "ctrl" | "control" => &mut modifiers.control,
                "alt" | "option" | "opt" => &mut modifiers.alt,
                "shift" => &mut modifiers.shift,
                "fn" | "function" => &mut modifiers.function,
                _ => return Err(format!("{name:?} in {text:?} isn't a modifier (cmd, ctrl, alt, shift, fn)")),
            };
            *flag = true;
        }
        Ok(modifiers)
    }
}

/// The time a pointer step takes to put the pointer on a node and look
/// again that it's still there.
fn aims(place: &Place) -> Duration {
    if place.target().is_some() { DRAG_FRAME } else { Duration::ZERO }
}

impl Step {
    /// How the step reads in messages: `step 3 (key "cmd-k")`.
    pub fn describe(&self) -> String {
        match self {
            Step::Key(keys) => format!("key {keys:?}"),
            Step::Type(text) => format!("type {text:?}"),
            Step::Click(click) => {
                let kind = match (click.button, click.count) {
                    (Button::Left, 1) => "click".to_owned(),
                    (Button::Left, 2) => "double click".to_owned(),
                    (Button::Left, _) => "triple click".to_owned(),
                    (button, 1) => format!("{} click", format!("{button:?}").to_lowercase()),
                    (button, count) => format!("{} click x{count}", format!("{button:?}").to_lowercase()),
                };
                let said = match &click.place {
                    Place::Point(point) => format!("{kind} at {},{}", point.x, point.y),
                    place => format!("{kind} {}", place.describe()),
                };
                if click.os { format!("{said} {LIKE_A_FINGER}") } else { said }
            }
            Step::Move(point) => format!("move to {},{}", point.x, point.y),
            Step::Hover(place) => format!("hover {}", place.describe()),
            Step::Unhover(node) => format!("unhover {}", node.describe()),
            Step::LongPress(press) => {
                let said = format!("long press {} for {}ms", press.place.describe(), press.duration);
                if press.os { format!("{said} {LIKE_A_FINGER}") } else { said }
            }
            Step::Scroll(scroll) => scroll.describe(),
            Step::Drag(drag) => drag.describe(),
            Step::PressAt(press) => match &press.modifiers {
                Some(keys) => format!("press {} and hold, with {keys}", press.place.describe()),
                None => format!("press {} and hold", press.place.describe()),
            },
            Step::MoveTo(to) => format!("move to {}", to.place.describe()),
            Step::Release(_) => "release".into(),
            Step::Clear(node) => format!("clear {}", node.describe()),
            Step::SetValue(set) => format!("set {} to {}", set.node.describe(), set.value),
            Step::Choose(Choose { node: Some(node), option, .. }) => {
                format!("choose {} in {}", option.describe(), node.describe())
            }
            Step::Choose(choose) => format!("choose {}", choose.option.describe()),
            Step::Drop(drop) => format!("drop {} on {}", drop.paths.join(", "), drop.place.describe()),
            Step::Menu(path) => format!("menu {path:?}"),
            Step::Menus(name) => format!("menus {name:?}"),
            Step::Wait(ms) => format!("wait {ms}ms"),
            Step::Resize(size) => format!("resize to {size}"),
            Step::Shot(name) => format!("shot {name:?}"),
            Step::Tree(name) => format!("tree {name:?}"),
            Step::Compare(Compare { name, node: None, .. }) => format!("compare {name:?}"),
            Step::Compare(Compare { name, node: Some(node), .. }) => {
                format!("compare {} with {name:?}", node.describe())
            }
            Step::Press(node) => format!("press {}", node.describe()),
            Step::Focus(node) => format!("focus {}", node.describe()),
            Step::Expect(check) => format!("expect {}", check.describe()),
            Step::Until(until) => format!("until {}", until.check().describe()),
            Step::Idle(_) => "wait for idle".into(),
            Step::Back => "back".into(),
            Step::Home => "home".into(),
            Step::TapOs(tap) => format!("tap os {:?}", tap.label),
            Step::Accessibility(Accessibility { skip: None }) => "check accessibility".into(),
            Step::Accessibility(Accessibility { skip: Some(skip) }) => format!("check accessibility skip {skip:?}"),
            Step::WaitForWindow(WaitWindow { window, gone: false, .. }) => format!("wait for window {window:?}"),
            Step::WaitForWindow(WaitWindow { window, gone: true, .. }) => {
                format!("wait for window {window:?} to close")
            }
            Step::CloseWindow(CloseWindow { window: None }) => "close window".into(),
            Step::CloseWindow(CloseWindow { window: Some(window) }) => format!("close window {window:?}"),
        }
    }

    /// Whether the step goes to the OS, like a finger, rather than to the
    /// app: a pointer step with `os` set, and `back` and `home`. Only a
    /// phone connection plays it (`slate drive --to`); `docs/protocol.md`
    /// says how.
    pub fn os(&self) -> bool {
        match self {
            Step::Click(Click { os, .. })
            | Step::LongPress(LongPress { os, .. })
            | Step::Scroll(Scroll { os, .. })
            | Step::Drag(Drag { os, .. }) => *os,
            Step::Back | Step::Home | Step::TapOs(_) => true,
            _ => false,
        }
    }

    /// The `POST /act` form an in-app server plays the step as, by its key
    /// in `GET /info`'s `act` list (`docs/protocol.md`). None for `wait`,
    /// `until`, `idle`, `expect`, `shot`, `tree`, `compare`,
    /// `accessibility` and `wait_for_window`, which don't go to it.
    pub fn act_form(&self) -> Option<&'static str> {
        Some(match self {
            Step::Key(_) => "key",
            Step::Type(_) => "type",
            Step::Click(_) => "click",
            Step::Move(_) => "move",
            Step::Scroll(_) => "scroll",
            Step::Drag(_) => "drag",
            Step::PressAt(_) => "press_at",
            Step::MoveTo(_) => "move_to",
            Step::Release(_) => "release",
            Step::Menu(_) => "menu",
            Step::Menus(_) => "menus",
            Step::Hover(_) => "hover",
            Step::Unhover(_) => "unhover",
            Step::LongPress(_) => "long_press",
            Step::Clear(_) => "clear",
            Step::SetValue(_) => "set_value",
            Step::Choose(_) => "choose",
            Step::Drop(_) => "drop",
            Step::Resize(_) => "resize",
            Step::Press(_) => "press",
            Step::Focus(_) => "focus",
            Step::CloseWindow(_) => "close_window",
            Step::Wait(_)
            | Step::Shot(_)
            | Step::Tree(_)
            | Step::Compare(_)
            | Step::Until(_)
            | Step::Idle(_)
            | Step::Expect(_)
            | Step::Back
            | Step::Home
            | Step::TapOs(_)
            | Step::Accessibility(_)
            | Step::WaitForWindow(_) => {
                return None;
            }
        })
    }

    /// Whether the step acts on the app: it sends input or changes the app,
    /// through the app's server or the phone's OS. A state check compares a
    /// node's area from before such a step with how it looks now
    /// (`docs/visible-state.md#a-state-change-has-to-show`). `menus` only
    /// reads the menu bar, so it doesn't act.
    pub fn acts(&self) -> bool {
        self.os() || (self.act_form().is_some() && !matches!(self, Step::Menus(_)))
    }

    /// The longest the app is given to settle after the step: up to
    /// [`SETTLE_TIMEOUT`] to be idle after one that acts, [`SETTLE`] after
    /// any other.
    pub fn settle(&self) -> Duration {
        if self.acts() { Duration::from_millis(SETTLE_TIMEOUT) } else { SETTLE }
    }

    /// Where the pointer goes before the button goes down, for a step the
    /// app plays with the pointer: a click, long press, drag, file drop, or
    /// a scroll at a place. The shot from before it is taken with the
    /// pointer there, so the hover it leaves doesn't count as its change.
    pub fn pointer_place(&self) -> Option<&Place> {
        match self {
            _ if self.os() => None,
            Step::Click(Click { place, .. })
            | Step::LongPress(LongPress { place, .. })
            | Step::Drop(FileDrop { place, .. })
            | Step::Scroll(Scroll { place: Some(place), .. })
            | Step::PressAt(PressAt { place, .. }) => Some(place),
            Step::Drag(drag) => Some(&drag.from),
            _ => None,
        }
    }

    /// Time the step takes on its own, before the settle after it.
    /// For a step that waits for something, the longest it waits.
    pub fn duration(&self) -> Duration {
        match self {
            Step::Wait(ms) => Duration::from_millis(*ms),
            Step::Click(click) => aims(&click.place),
            Step::Hover(place) => aims(place),
            Step::LongPress(press) => aims(&press.place) + Duration::from_millis(press.duration),
            Step::Drag(drag) => aims(&drag.from) + drag.frame() * (drag.moves + 1),
            Step::Drop(drop) => aims(&drop.place) + DRAG_FRAME * 2,
            Step::PressAt(press) => aims(&press.place) + DRAG_FRAME,
            Step::MoveTo(to) => aims(&to.place) + to.frame() * to.moves,
            Step::Release(_) => DRAG_FRAME,
            Step::Scroll(Scroll { until: Some(_), timeout, .. }) => Duration::from_millis(*timeout),
            Step::Choose(choose) => Duration::from_millis(choose.timeout),
            Step::Clear(_) | Step::SetValue(_) => SETTLE * 2,
            Step::Until(until) => Duration::from_millis(until.timeout),
            Step::Idle(idle) => Duration::from_millis(idle.timeout),
            Step::TapOs(tap) => Duration::from_millis(tap.timeout) + OS_SETTLE,
            Step::WaitForWindow(wait) => Duration::from_millis(wait.timeout),
            _ => Duration::ZERO,
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        let modifiers = |text: &Option<String>| text.as_deref().map(Modifiers::parse).transpose().map(drop);
        match self {
            Step::Key(keys) if keys.split_whitespace().next().is_none() => Err("no keys to press".into()),
            Step::Type(text) if text.is_empty() => Err("no text to type".into()),
            Step::Click(click) => {
                click.place.check()?;
                if !(1..=3).contains(&click.count) {
                    return Err(format!("count {} should be 1, 2 or 3", click.count));
                }
                if click.os && (click.button != Button::Left || click.modifiers.is_some()) {
                    return Err("a click like a finger is a tap: the left button, with no modifier keys".into());
                }
                modifiers(&click.modifiers)
            }
            Step::Move(point) => Place::Point(*point).check(),
            Step::Hover(place) => place.check(),
            Step::LongPress(press) => {
                press.place.check()?;
                if !(1..=60_000).contains(&press.duration) {
                    return Err(format!("duration {} should be 1 to 60000 ms", press.duration));
                }
                Ok(())
            }
            Step::Scroll(scroll) => scroll.check(),
            Step::Drag(drag) => {
                drag.from.check()?;
                match (&drag.to, drag.by) {
                    (Some(to), None) => to.check()?,
                    (None, Some(by)) => Place::Point(by).check()?,
                    (Some(_), Some(_)) => return Err("drag to a place or by an offset, not both".into()),
                    (None, None) => {
                        return Err("a drag needs to (a place) or by (an offset, {\"x\": 40, \"y\": 0})".into());
                    }
                }
                if !(1..=100).contains(&drag.moves) {
                    return Err(format!("moves {} should be 1 to 100", drag.moves));
                }
                if drag.duration.is_some_and(|ms| ms > 60_000) {
                    return Err("a drag's duration should be at most 60000 ms".into());
                }
                if drag.os && drag.modifiers.is_some() {
                    return Err("a drag like a finger can't hold modifier keys".into());
                }
                modifiers(&drag.modifiers)
            }
            Step::PressAt(press) => {
                press.place.check()?;
                modifiers(&press.modifiers)
            }
            Step::MoveTo(to) => {
                to.place.check()?;
                if !(1..=100).contains(&to.moves) {
                    return Err(format!("moves {} should be 1 to 100", to.moves));
                }
                if to.duration.is_some_and(|ms| ms > 60_000) {
                    return Err("a move's duration should be at most 60000 ms".into());
                }
                Ok(())
            }
            Step::SetValue(SetValue { value: NodeValue::Number(number), .. }) if !number.is_finite() => {
                Err("the value isn't a number".into())
            }
            Step::SetValue(set) => set.node.check(),
            Step::Choose(choose) => {
                choose.node.as_ref().map(Target::check).transpose()?;
                choose.option.check()
            }
            Step::Drop(drop) => {
                drop.place.check()?;
                if drop.paths.is_empty() || drop.paths.iter().any(String::is_empty) {
                    return Err("say which files to drop: paths, from the steps file's folder".into());
                }
                Ok(())
            }
            Step::Menu(path) => menu_path(path).map(drop),
            Step::TapOs(tap) => {
                if tap.label.trim().is_empty() {
                    return Err("say what to tap by the label the OS gives it, like tap os \"Allow\"".into());
                }
                Ok(())
            }
            Step::Press(node) | Step::Focus(node) | Step::Unhover(node) | Step::Clear(node) => node.check(),
            Step::Expect(check) => check.check(),
            Step::Until(until) => until.check().check(),
            Step::Idle(idle) if idle.timeout > MAX_IDLE_TIMEOUT => {
                Err(format!("timeout {} should be at most {MAX_IDLE_TIMEOUT} ms", idle.timeout))
            }
            Step::Shot(name) | Step::Menus(name) | Step::Tree(name) => check_shot_name(name),
            Step::Compare(compare) => compare.check(),
            Step::Accessibility(Accessibility { skip: Some(skip) }) if skip.trim().is_empty() => {
                Err("say which skip file, like check accessibility skip \"a11y.skip\"".into())
            }
            Step::WaitForWindow(wait) if wait.window.trim().is_empty() => {
                Err("say which window by its title, like wait for window \"Accounts\"".into())
            }
            Step::WaitForWindow(wait) if wait.timeout > MAX_IDLE_TIMEOUT => {
                Err(format!("timeout {} should be at most {MAX_IDLE_TIMEOUT} ms", wait.timeout))
            }
            Step::CloseWindow(CloseWindow { window: Some(window) }) if window.trim().is_empty() => {
                Err("say which window by its title, like close window \"Accounts\"".into())
            }
            _ => Ok(()),
        }
    }
}

/// A shot's name becomes a file name, so it can't climb out of the folder.
fn check_shot_name(name: &str) -> Result<(), String> {
    let fine = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ');
    if name.is_empty() || name.starts_with('.') || !name.chars().all(fine) {
        return Err(format!(
            "shot name {name:?} should be letters, digits, '-', '_', '.' or spaces, not starting with '.'"
        ));
    }
    Ok(())
}

/// The steps from a steps file, checked: every shot and menu bar record has
/// a name of its own.
pub fn parse(text: &str) -> Result<Vec<Step>, String> {
    let steps: Vec<Step> = serde_json::from_str(text).map_err(|error| format!("not a list of steps: {error}"))?;
    let mut names = HashSet::new();
    for (index, step) in steps.iter().enumerate() {
        step.check().map_err(|problem| format!("step {} ({}): {problem}", index + 1, step.describe()))?;
        if let Step::Shot(name) | Step::Menus(name) | Step::Tree(name) | Step::Compare(Compare { name, .. }) = step
            && !names.insert(name.as_str())
        {
            return Err(format!("step {}: there's already a shot, menus, tree or compare called {name:?}", index + 1));
        }
    }
    Ok(steps)
}

/// Reads and checks a steps file.
pub fn read(path: &Path) -> Result<Vec<Step>, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("reading {}: {error}", path.display()))?;
    parse(&text).map_err(|problem| format!("{}: {problem}", path.display()))
}

/// The longest the steps take to play, waits and settles included: a step
/// that acts settles for up to [`SETTLE_TIMEOUT`], any other for [`SETTLE`].
pub fn duration(steps: &[Step]) -> Duration {
    steps.iter().map(|step| step.duration() + step.settle()).sum()
}

/// One shot the app took during the drive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DriveShot {
    /// The name from the steps file.
    pub name: String,
    #[serde(flatten)]
    pub shot: Shot,
}

/// What the app writes into `SLATE_OUT` when the drive is over.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Drive {
    /// How many steps were played to the end.
    pub played: usize,
    /// The shots taken, in order.
    pub shots: Vec<DriveShot>,
    /// The names of the menu bar records saved (`<name>.json`), in order.
    #[serde(default)]
    pub menus: Vec<String>,
    /// The names of the accessibility trees saved (`<name>.json`), in order.
    #[serde(default)]
    pub trees: Vec<String>,
    /// Why the drive stopped early, if it did.
    pub error: Option<String>,
    /// What the app took of its time and look.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<crate::look::Report>,
}

impl Drive {
    /// Writes the record all at once, so the command never reads half of it.
    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let partial = dir.join(format!("{DRIVE_FILE}.partial"));
        std::fs::write(&partial, text)?;
        std::fs::rename(partial, dir.join(DRIVE_FILE))
    }

    /// Reads the record from `dir`: `Ok(None)` while the drive is still going.
    pub fn read(dir: &Path) -> std::io::Result<Option<Self>> {
        match std::fs::read_to_string(dir.join(DRIVE_FILE)) {
            Ok(text) => serde_json::from_str(&text).map(Some).map_err(std::io::Error::other),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Query;

    #[test]
    fn reads_every_kind_of_step() {
        let steps = parse(
            r#"[
                {"key": "cmd-k"},
                {"type": "hello"},
                {"click": {"x": 10, "y": 20.5}},
                {"click": {"x": 1, "y": 2, "button": "right", "count": 2, "modifiers": "cmd-shift"}},
                {"move": {"x": 3, "y": 4}},
                {"scroll": {"x": 5, "y": 6, "dy": 120}},
                {"wait": 250},
                {"resize": "1280x820"},
                {"shot": "after typing"},
                {"drag": {"from": {"x": 300, "y": 400}, "to": {"x": 420, "y": 400}}},
                {"drag": {"from": {"x": 1, "y": 2}, "to": {"x": 3, "y": 4}, "moves": 4, "modifiers": "alt"}},
                {"menu": "View > Hide Sidebar"},
                {"menus": "menu bar"},
                {"tree": "start"},
                {"press": "send"},
                {"focus": {"role": "text field", "label": "To"}},
                {"until": "sent"},
                {"until": {"node": {"label": "Sent"}, "timeout": 900}},
                {"click": {"node": "inbox", "count": 2}},
                {"press": {"select": "button \"Send\" in #composer"}},
                {"until": {"node": {"select": "row ~\"sent\""}, "timeout": 900}}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                Step::Key("cmd-k".into()),
                Step::Type("hello".into()),
                Step::Click(Click::at(10., 20.5)),
                Step::Click(Click {
                    button: Button::Right,
                    count: 2,
                    modifiers: Some("cmd-shift".into()),
                    ..Click::at(1., 2.)
                }),
                Step::Move(Point { x: 3., y: 4. }),
                Step::Scroll(Scroll::at(5., 6., 0., 120.)),
                Step::Wait(250),
                Step::Resize(Size { width: 1280., height: 820. }),
                Step::Shot("after typing".into()),
                Step::Drag(Drag::between(Point { x: 300., y: 400. }, Point { x: 420., y: 400. })),
                Step::Drag(Drag {
                    moves: 4,
                    modifiers: Some("alt".into()),
                    ..Drag::between(Point { x: 1., y: 2. }, Point { x: 3., y: 4. })
                }),
                Step::Menu("View > Hide Sidebar".into()),
                Step::Menus("menu bar".into()),
                Step::Tree("start".into()),
                Step::Press(Target::Id("send".into())),
                Step::Focus(Target::Match(Query {
                    id: None,
                    role: Some("text field".into()),
                    label: Some("To".into())
                })),
                Step::Until(Until::exists(Target::Id("sent".into()), UNTIL_TIMEOUT)),
                Step::Until(Until::exists(
                    Target::Match(Query { label: Some("Sent".into()), ..Default::default() }),
                    900
                )),
                Step::Click(Click { place: Place::node(Target::Id("inbox".into())), count: 2, ..Click::at(0., 0.) }),
                Step::Press(Target::Select("button \"Send\" in #composer".parse().unwrap())),
                Step::Until(Until::exists(Target::Select("row ~\"sent\"".parse().unwrap()), 900)),
            ]
        );
    }

    #[test]
    fn reads_expects_and_untils_with_a_condition() {
        use crate::check::{Count, State, TextTest};
        let id = |id: &str| Target::Id(id.into());
        let steps = parse(
            r##"[
                {"expect": "send"},
                {"expect": {"node": "send", "is": "not focused"}},
                {"expect": {"select": "#message", "text": {"contains": "ell"}}},
                {"until": {"node": "send", "is": "enabled"}},
                {"until": {"node": {"select": "row"}, "count": {"at_least": 2}, "timeout": 900}}
            ]"##,
        )
        .unwrap();
        assert_eq!(
            steps,
            [
                Step::Expect(Check::exists(id("send"))),
                Step::Expect(Check { node: id("send"), condition: Condition::Is { state: State::Focused, not: true } }),
                Step::Expect(Check {
                    node: Target::Select("#message".parse().unwrap()),
                    condition: Condition::Text { test: TextTest::Contains("ell".into()), not: false },
                }),
                Step::Until(Until {
                    node: id("send"),
                    condition: Condition::Is { state: State::Enabled, not: false },
                    timeout: UNTIL_TIMEOUT
                }),
                Step::Until(Until {
                    node: Target::Select("row".parse().unwrap()),
                    condition: Condition::Count(Count::AtLeast(2)),
                    timeout: 900
                }),
            ]
        );
        let described: Vec<String> = steps.iter().map(Step::describe).collect();
        assert_eq!(
            described,
            [
                r#"expect "send""#,
                r#"expect "send" is not focused"#,
                r##"expect #message text contains "ell""##,
                r#"until "send" is enabled"#,
                "until count of row is at least 2",
            ]
        );
        assert_eq!(steps[3].duration(), Duration::from_secs(10));
    }

    #[test]
    fn reads_the_node_actions() {
        let id = |id: &str| Target::Id(id.into());
        let steps = parse(
            r#"[
                {"click": "send"},
                {"click": {"select": "row in #inbox first", "button": "right"}},
                {"click": {"node": "volume", "at": 30}},
                {"click": {"node": "pad", "at": {"x": 10}, "count": 2}},
                {"hover": "send"},
                {"hover": {"x": 4, "y": 5}},
                {"unhover": "send"},
                {"long_press": "pad"},
                {"long_press": {"node": "pad", "duration": 1200}},
                {"scroll": {"node": "rows", "ticks": -3}},
                {"scroll": {"node": "rows", "to": "bottom"}},
                {"scroll": {"until": "row-20"}},
                {"scroll": {"node": "rows", "until": "row-20", "dy": 40, "timeout": 3000}},
                {"drag": {"from": "chip", "to": {"node": "bin", "at": {"y": 10}}, "duration": 300}},
                {"drag": {"from": "thumb", "by": {"x": 40, "y": 0}}},
                {"clear": "message"},
                {"set_value": {"node": "volume", "value": 40}},
                {"set_value": {"node": "message", "value": "hi"}},
                {"choose": {"node": "fruit", "option": {"role": "menu item", "label": "Pear"}}},
                {"choose": {"option": "fruit-pear", "timeout": 900}},
                {"drop": {"node": "zone", "paths": ["a.txt", "/tmp/b.png"]}}
            ]"#,
        )
        .unwrap();
        let rows = || Some(Place::node(id("rows")));
        let scroll = Scroll { place: None, ..Scroll::at(0., 0., 0., 0.) };
        assert_eq!(
            steps,
            [
                Step::Click(Click { place: Place::node(id("send")), ..Click::at(0., 0.) }),
                Step::Click(Click {
                    place: Place::node(Target::Select("row in #inbox first".parse().unwrap())),
                    button: Button::Right,
                    ..Click::at(0., 0.)
                }),
                Step::Click(Click {
                    place: Place::Node { node: id("volume"), at: Some(At::Along(30.)) },
                    ..Click::at(0., 0.)
                }),
                Step::Click(Click {
                    place: Place::Node { node: id("pad"), at: Some(At::Point { x: 10., y: 50. }) },
                    count: 2,
                    ..Click::at(0., 0.)
                }),
                Step::Hover(Place::node(id("send"))),
                Step::Hover(Place::Point(Point { x: 4., y: 5. })),
                Step::Unhover(id("send")),
                Step::LongPress(LongPress { place: Place::node(id("pad")), duration: LONG_PRESS, os: false }),
                Step::LongPress(LongPress { place: Place::node(id("pad")), duration: 1200, os: false }),
                Step::Scroll(Scroll { place: rows(), ticks: Some(-3.), ..scroll.clone() }),
                Step::Scroll(Scroll { place: rows(), to: Some(Edge::Bottom), ..scroll.clone() }),
                Step::Scroll(Scroll { until: Some(id("row-20")), ..scroll.clone() }),
                Step::Scroll(Scroll { place: rows(), until: Some(id("row-20")), dy: 40., timeout: 3000, ..scroll }),
                Step::Drag(Drag {
                    from: Place::node(id("chip")),
                    to: Some(Place::Node { node: id("bin"), at: Some(At::Point { x: 50., y: 10. }) }),
                    duration: Some(300),
                    ..Drag::between(Point { x: 0., y: 0. }, Point { x: 0., y: 0. })
                }),
                Step::Drag(Drag {
                    from: Place::node(id("thumb")),
                    to: None,
                    by: Some(Point { x: 40., y: 0. }),
                    ..Drag::between(Point { x: 0., y: 0. }, Point { x: 0., y: 0. })
                }),
                Step::Clear(id("message")),
                Step::SetValue(SetValue { node: id("volume"), value: NodeValue::Number(40.) }),
                Step::SetValue(SetValue { node: id("message"), value: NodeValue::Text("hi".into()) }),
                Step::Choose(Choose {
                    node: Some(id("fruit")),
                    option: Target::Match(Query {
                        role: Some("menu item".into()),
                        label: Some("Pear".into()),
                        ..Default::default()
                    }),
                    timeout: UNTIL_TIMEOUT,
                }),
                Step::Choose(Choose { node: None, option: id("fruit-pear"), timeout: 900 }),
                Step::Drop(FileDrop {
                    place: Place::node(id("zone")),
                    paths: vec!["a.txt".into(), "/tmp/b.png".into()]
                }),
            ]
        );
        let described: Vec<String> = steps.iter().map(Step::describe).collect();
        assert_eq!(described[0], "click \"send\"");
        assert_eq!(described[1], "right click row in #inbox first");
        assert_eq!(described[2], "click \"volume\" at 30%");
        assert_eq!(described[3], "double click \"pad\" at 10%,50%");
        assert_eq!(described[11], "scroll its scroll area until \"row-20\" shows");
        assert_eq!(described[16], "set \"volume\" to 40");
        assert_eq!(described[18], "choose menu item \"Pear\" in \"fruit\"");
    }

    #[test]
    fn steps_write_back_the_way_they_read() {
        let text = r#"[
            {"click": {"node": "volume", "at": 30, "count": 2}},
            {"click": {"x": 1, "y": 2, "button": "right"}},
            {"long_press": {"select": "row first", "duration": 900}},
            {"scroll": {"x": 5, "y": 6, "dy": 120}},
            {"scroll": {"until": "row-20", "dy": 40}},
            {"drag": {"from": "chip", "to": {"node": "bin", "at": {"x": 10, "y": 90}}, "duration": 300}},
            {"drop": {"node": "zone", "paths": ["a.txt"]}},
            {"set_value": {"node": "volume", "value": 4.5}},
            {"until": "sent"},
            {"until": {"node": "send", "is": "not disabled", "timeout": 900}},
            {"expect": "send"},
            {"expect": {"select": "row", "count": {"between": [1, 3]}}},
            {"expect": {"node": "volume", "value": {"greater": 2}}},
            {"expect": {"node": "message", "text": {"not_matches": "^\\s*$"}}}
        ]"#;
        let steps = parse(text).unwrap();
        let again = parse(&serde_json::to_string(&steps).unwrap()).unwrap();
        assert_eq!(steps, again);
    }

    #[test]
    fn a_point_in_a_node_stays_in_it() {
        let frame = Frame { x: 100., y: 20., width: 200., height: 10. };
        assert_eq!(At::Along(0.).point(&frame), Point { x: 100., y: 25. });
        assert_eq!(At::Along(25.).point(&frame), Point { x: 150., y: 25. });
        assert_eq!(At::Along(100.).point(&frame), Point { x: 299.5, y: 25. });
        let tall = Frame { x: 0., y: 0., width: 10., height: 100. };
        assert_eq!(At::Along(30.).point(&tall), Point { x: 5., y: 70. });
        assert_eq!(At::Point { x: 0., y: 100. }.point(&tall), Point { x: 0., y: 99.5 });
    }

    #[test]
    fn a_value_matches_as_text_or_as_a_number() {
        assert!(NodeValue::Number(40.).matches(Some("40")));
        assert!(NodeValue::Number(40.).matches(Some("40.0")));
        assert!(!NodeValue::Number(40.).matches(Some("41")));
        assert!(!NodeValue::Number(40.).matches(None));
        assert!(NodeValue::Text(String::new()).matches(None));
        assert!(NodeValue::Text("hi".into()).matches(Some("hi")));
    }

    #[test]
    fn steps_name_the_act_form_a_server_plays_them_as() {
        let steps = parse(
            r#"[{"key": "j"}, {"click": {"node": "send"}}, {"scroll": {"x": 1, "y": 2, "dy": 3}},
                {"long_press": "pad"}, {"set_value": {"node": "volume", "value": 4}}]"#,
        );
        let forms: Vec<_> = steps.unwrap().iter().map(Step::act_form).collect();
        assert_eq!(forms, [Some("key"), Some("click"), Some("scroll"), Some("long_press"), Some("set_value")]);
        for step in [Step::Wait(1), Step::Shot("a".into()), Step::Tree("a".into())] {
            assert_eq!(step.act_form(), None, "{step:?}");
        }
        let until = Step::Until(Until::exists(Target::Id("sent".into()), 1));
        assert_eq!(until.act_form(), None);
        assert_eq!(Step::Expect(Check::exists(Target::Id("sent".into()))).act_form(), None);
    }

    #[test]
    fn steps_that_send_input_act_and_pointer_steps_name_where_the_pointer_goes() {
        let steps = parse(
            r#"[{"click": "send"}, {"click": {"node": "send", "os": true}}, {"key": "j"}, "back",
                {"menu": "View > Hide Sidebar"}, {"drag": {"from": "a", "by": {"x": 4, "y": 0}}},
                {"scroll": {"node": "list", "dy": 3}}, {"type": "hi"}, {"menus": "bar"},
                {"wait": 5}, {"expect": "send"}, {"until": "send"}, {"shot": "s"}, {"tree": "t"},
                {"compare": "c"}]"#,
        )
        .unwrap();
        let acts: Vec<bool> = steps.iter().map(Step::acts).collect();
        let mut wanted = [true; 8].to_vec();
        wanted.extend([false; 7]);
        assert_eq!(acts, wanted);
        let pointer: Vec<bool> = steps.iter().map(|step| step.pointer_place().is_some()).collect();
        assert_eq!(&pointer[..8], [true, false, false, false, false, true, true, false]);
    }

    #[test]
    fn a_compare_reads_a_name_or_its_options() {
        let steps = parse(
            r#"[{"compare": "home"}, {"compare": {"name": "card", "node": "profile", "tolerance": 0,
                "allow_percent": 0.5, "mask": ["clock", {"select": "image"}]}}]"#,
        )
        .unwrap();
        assert_eq!(steps[0], Step::Compare(Compare::window("home")));
        let Step::Compare(card) = &steps[1] else { panic!("{steps:?}") };
        assert_eq!((card.tolerance, card.allow_percent, card.mask.len()), (0, 0.5, 2));
        assert_eq!(
            (steps[0].describe(), steps[1].describe()),
            ("compare \"home\"".to_owned(), "compare \"profile\" with \"card\"".to_owned())
        );
        assert_eq!(steps[1].act_form(), None);
        let text = serde_json::to_string(&steps).unwrap();
        assert_eq!(parse(&text).unwrap(), steps);
        for (bad, said) in [
            (r#"[{"compare": "a/b"}]"#, "shot name"),
            (r#"[{"compare": {"name": "a", "allow_percent": 101}}]"#, "0 to 100"),
            (r#"[{"compare": {"name": "a", "tolerance": 256}}]"#, "256"),
            (r#"[{"compare": {"name": "a", "masks": []}}]"#, "unknown field `masks`"),
            (r#"[{"shot": "a"}, {"compare": "a"}]"#, "already a shot"),
        ] {
            let problem = parse(bad).unwrap_err();
            assert!(problem.contains(said), "{problem}");
        }
    }

    #[test]
    fn a_drag_in_stages_reads_and_writes_its_json() {
        let steps = parse(
            r#"[
                {"press_at": {"node": "card", "at": 25, "modifiers": "alt"}},
                {"move_to": {"x": 10, "y": 20, "moves": 4, "duration": 400}},
                {"move_to": "done"},
                {"release": {}}
            ]"#,
        )
        .unwrap();
        let press = PressAt {
            place: Place::Node { node: Target::Id("card".into()), at: Some(At::Along(25.)) },
            modifiers: Some("alt".into()),
        };
        let to = MoveTo { place: Place::Point(Point { x: 10., y: 20. }), moves: 4, duration: Some(400) };
        assert_eq!(
            steps,
            [
                Step::PressAt(press),
                Step::MoveTo(to.clone()),
                Step::MoveTo(MoveTo::to(Place::node(Target::Id("done".into())))),
                Step::Release(Release {}),
            ]
        );
        for step in &steps {
            let json = serde_json::to_value(step).unwrap();
            assert_eq!(&serde_json::from_value::<Step>(json).unwrap(), step);
            assert!(step.acts(), "{}", step.describe());
        }
        assert_eq!(serde_json::to_value(&steps[3]).unwrap(), serde_json::json!({"release": {}}));
        assert_eq!(steps[0].describe(), "press \"card\" at 25% and hold, with alt");
        assert_eq!(to.frame(), Duration::from_millis(100));
        assert_eq!(Step::MoveTo(to).duration(), Duration::from_millis(400));
    }

    #[test]
    fn a_drag_moves_evenly_and_ends_where_it_says() {
        let (from, to) = (Point { x: 100., y: 50. }, Point { x: 200., y: 30. });
        assert_eq!(drag_point(from, to, 1, 4), Point { x: 125., y: 45. });
        assert_eq!(drag_point(from, to, 4, 4), to);
        let drag = Drag { moves: 4, ..Drag::between(from, to) };
        assert_eq!(Step::Drag(drag.clone()).duration(), DRAG_FRAME * 5);
        let slow = Drag { duration: Some(1000), ..drag };
        assert_eq!(slow.frame(), Duration::from_millis(200));
        assert_eq!(Step::Drag(slow).duration(), Duration::from_millis(1000));
    }

    #[test]
    fn a_menu_path_names_a_menu_and_an_item() {
        assert_eq!(menu_path("View > Hide Sidebar").unwrap(), ["View", "Hide Sidebar"]);
        assert_eq!(menu_path("File>Open Recent > notes.md").unwrap(), ["File", "Open Recent", "notes.md"]);
        assert!(menu_path("View").is_err());
        assert!(menu_path("View > ").is_err());
    }

    #[test]
    fn refuses_steps_it_cannot_play() {
        for (text, wanted) in [
            (r#"{"key": "j"}"#, "not a list"),
            (r#"[{"push": "j"}]"#, "unknown variant"),
            (r#"[{"click": {"x": 1}}]"#, "needs x and y"),
            (r#"[{"click": {"x": 1, "y": 2, "node": "send"}}]"#, "not both"),
            (r#"[{"click": {"node": {}}}]"#, "say which node"),
            (r#"[{"press": ""}]"#, "id is empty"),
            (r#"[{"focus": {}}]"#, "say which node"),
            (r#"[{"until": {"node": {}}}]"#, "say which node"),
            (r#"[{"press": {"select": "button \"Send"}}]"#, "no closing quote (column 8)"),
            (r#"[{"focus": {"select": "[colour]"}}]"#, "no property `colour`"),
            (r#"[{"click": {"node": {"select": "row nth 0"}}}]"#, "(column 9)"),
            (r#"[{"until": {"select": "row,"}}]"#, "(column 5)"),
            (r#"[{"until": {"node": {"select": "row,"}, "timeout": 9}}]"#, "(column 5)"),
            (r#"[{"until": {"node": "send", "timeout": "soon"}}]"#, "isn't milliseconds"),
            (r#"[{"until": {"node": "send", "is": "ready"}}]"#, "isn't a state"),
            (r#"[{"until": {"node": "send", "wait": 9}}]"#, "unknown field \"wait\""),
            (r#"[{"expect": {"node": "send", "text": {"matches": "("}}}]"#, "isn't a regex"),
            (r#"[{"expect": {"node": "send", "is": "enabled", "count": 1}}]"#, "one condition"),
            (r#"[{"expect": {"select": "row,"}}]"#, "(column 5)"),
            (r#"[{"expect": {}}]"#, "say which node"),
            (r##"[{"press": {"select": "#send", "role": "button"}}]"##, "unknown field"),
            (r#"[{"press": {"lable": "Send"}}]"#, "unknown field `lable`"),
            (r#"[{"press": 7}]"#, "a node is an id"),
            (r#"[{"tree": "a"}, {"shot": "a"}]"#, "step 2: there's already"),
            (r#"[{"tree": "../a"}]"#, "shot name"),
            (r#"[{"click": {"x": 1, "y": 2, "z": 3}}]"#, "unknown field"),
            (r#"[{"resize": "big"}]"#, "1280x820"),
            (r#"[{"key": "  "}]"#, "step 1 (key"),
            (r#"[{"type": ""}]"#, "no text"),
            (r#"[{"click": {"x": 1, "y": 2, "count": 4}}]"#, "count 4"),
            (r#"[{"click": {"x": 1, "y": 2, "modifiers": "hyper"}}]"#, "isn't a modifier"),
            (r#"[{"shot": "../escape"}]"#, "shot name"),
            (r#"[{"shot": ""}]"#, "shot name"),
            (r#"[{"shot": "a"}, {"wait": 1}, {"shot": "a"}]"#, "step 3: there's already"),
            (r#"[{"shot": "a"}, {"menus": "a"}]"#, "step 2: there's already"),
            (r#"[{"menus": "../bar"}]"#, "shot name"),
            (r#"[{"menu": "Quit"}]"#, "should name a menu and an item"),
            (r#"[{"drag": {"from": {"x": 1, "y": 2}}}]"#, "a drag needs to"),
            (r#"[{"drag": {"from": "a", "to": "b", "by": {"x": 1, "y": 0}}}]"#, "not both"),
            (r#"[{"drag": {"to": "b"}}]"#, "missing field `from`"),
            (r#"[{"click": {"node": "volume", "at": 120}}]"#, "0 to 100"),
            (r#"[{"click": {"node": "volume", "at": {"z": 1}}}]"#, "unknown field `z`"),
            (r#"[{"click": {"at": 30}}]"#, "{\"node\": …, \"at\": …}"),
            (r#"[{"click": {"count": 2}}]"#, "needs x and y, or a node"),
            (r#"[{"click": 7}]"#, "needs x and y, or a node"),
            (r#"[{"hover": {"y": 4}}]"#, "needs x and y"),
            (r#"[{"unhover": {}}]"#, "say which node"),
            (r#"[{"long_press": {"node": "a", "duration": 0}}]"#, "duration 0"),
            (r#"[{"long_press": {"node": "a", "for": 9}}]"#, "unknown field `for`"),
            (r#"[{"scroll": {"node": "list"}}]"#, "say how far"),
            (r#"[{"scroll": {"node": "list", "dy": 9, "ticks": 2}}]"#, "one of them"),
            (r#"[{"scroll": {"dy": 9}}]"#, "needs x and y, or a node to scroll over"),
            (r#"[{"scroll": {"until": "row-9", "to": "top"}}]"#, "not ticks or to"),
            (r#"[{"scroll": {"node": "list", "to": "middle"}}]"#, "unknown variant `middle`"),
            (r#"[{"set_value": {"node": "volume"}}]"#, "missing field `value`"),
            (r#"[{"set_value": {"node": "", "value": 3}}]"#, "id is empty"),
            (r#"[{"choose": {"node": "fruit"}}]"#, "missing field `option`"),
            (r#"[{"choose": {"node": "fruit", "option": {}}}]"#, "say which node"),
            (r#"[{"drop": {"node": "zone", "paths": []}}]"#, "say which files"),
            (r#"[{"drop": {"paths": ["a.txt"]}}]"#, "a drop needs x and y, or a node"),
            (r#"[{"clear": 3}]"#, "a node is an id"),
            (r#"[{"drag": {"from": {"x": 1, "y": 2}, "to": {"x": 3, "y": 4}, "moves": 0}}]"#, "moves 0"),
            (r#"[{"press_at": {"modifiers": "alt"}}]"#, "a press_at needs x and y, or a node"),
            (r#"[{"press_at": {"node": "a", "button": "right"}}]"#, "unknown field `button`"),
            (r#"[{"press_at": {"node": "a", "modifiers": "meta"}}]"#, "isn't a modifier"),
            (r#"[{"move_to": {"node": "a", "moves": 0}}]"#, "moves 0"),
            (r#"[{"move_to": {"duration": 9}}]"#, "a move_to needs x and y, or a node"),
            (r#"[{"release": {"node": "a"}}]"#, "unknown field `node`"),
            (
                r#"[{"drag": {"from": {"x": 1, "y": 2}, "to": {"x": 3, "y": 4}, "modifiers": "meta"}}]"#,
                "isn't a modifier",
            ),
        ] {
            let problem = parse(text).unwrap_err();
            assert!(problem.contains(wanted), "{text}: {problem}");
        }
    }

    #[test]
    fn modifiers_read_their_usual_names() {
        assert_eq!(
            Modifiers::parse("cmd-shift").unwrap(),
            Modifiers { platform: true, shift: true, ..Default::default() }
        );
        assert_eq!(
            Modifiers::parse("ctrl+option+fn").unwrap(),
            Modifiers { control: true, alt: true, function: true, ..Default::default() }
        );
        assert_eq!(Modifiers::parse("").unwrap(), Modifiers::default());
    }

    #[test]
    fn duration_counts_waits_and_a_settle_per_step() {
        let steps = [Step::Wait(200), Step::Key("j".into()), Step::Wait(100)];
        // The key acts, so it may wait for the app to be idle.
        assert_eq!(duration(&steps), Duration::from_millis(300 + SETTLE_TIMEOUT) + SETTLE * 2);
        let until = Step::Until(Until::exists(Target::Id("sent".into()), 900));
        assert_eq!(until.duration(), Duration::from_millis(900));
        assert_eq!(Step::Expect(Check::exists(Target::Id("sent".into()))).duration(), Duration::ZERO);
        let scroll =
            Step::Scroll(Scroll { place: None, until: Some(Target::Id("row".into())), ..Scroll::at(0., 0., 0., 0.) });
        assert_eq!(scroll.duration(), Duration::from_millis(SCROLL_TIMEOUT));
        let press =
            Step::LongPress(LongPress { place: Place::Point(Point { x: 1., y: 1. }), duration: 700, os: false });
        assert_eq!(press.duration(), Duration::from_millis(700));
    }

    #[test]
    fn os_steps_read_write_and_check() {
        let steps = parse(
            r#"[{"click": {"node": "allow", "os": true}}, {"long_press": {"x": 5, "y": 6, "os": true}},
                {"scroll": {"node": "rows", "dy": 300, "os": true}},
                {"drag": {"from": "a", "to": "b", "os": true}}, "back", "home", {"click": "plain"}]"#,
        )
        .unwrap();
        assert!(steps[..6].iter().all(Step::os), "{steps:?}");
        assert!(!steps[6].os());
        assert_eq!((steps[4].clone(), steps[5].clone()), (Step::Back, Step::Home));
        assert_eq!(steps[0].describe(), "click \"allow\" like a finger");
        assert_eq!(steps[3].describe(), "drag \"a\" to \"b\" like a finger");
        assert_eq!((steps[4].describe(), steps[4].act_form()), ("back".to_owned(), None));
        // Written back the same way, and `os` left out when it's off.
        let written = serde_json::to_value(&steps).unwrap();
        assert_eq!(
            written[0],
            serde_json::json!({"click": {"node": "allow", "button": "left", "count": 1, "os": true}})
        );
        assert_eq!(written[4], serde_json::json!("back"));
        assert_eq!(written[6]["click"].get("os"), None);
        assert_eq!(parse(&written.to_string()).unwrap(), steps);
        for (bad, says) in [
            (r#"[{"click": {"node": "a", "button": "right", "os": true}}]"#, "the left button"),
            (r#"[{"click": {"node": "a", "modifiers": "cmd", "os": true}}]"#, "no modifier keys"),
            (r#"[{"scroll": {"node": "a", "ticks": 2, "os": true}}]"#, "by dx or dy"),
            (r#"[{"scroll": {"until": "a", "dy": 40, "os": true}}]"#, "until a node"),
            (r#"[{"drag": {"from": "a", "by": {"x": 1, "y": 0}, "modifiers": "alt", "os": true}}]"#, "modifier"),
        ] {
            let problem = parse(bad).unwrap_err();
            assert!(problem.contains(says), "{bad}: {problem}");
        }
    }

    #[test]
    fn tap_os_takes_a_label_or_a_label_and_timeout() {
        let steps =
            parse(r#"["home", {"tap_os": "Allow"}, {"tap_os": {"label": "Don't Allow", "timeout": 2000}}]"#).unwrap();
        assert_eq!(steps[1], Step::TapOs(OsTap::new("Allow")));
        assert_eq!(steps[2], Step::TapOs(OsTap { label: "Don't Allow".into(), timeout: 2000 }));
        assert!(steps[1].os() && steps[1].act_form().is_none());
        assert_eq!(steps[1].describe(), "tap os \"Allow\"");
        assert_eq!(steps[2].duration(), Duration::from_millis(2000) + OS_SETTLE);
        let written = serde_json::to_value(&steps).unwrap();
        assert_eq!(written[1], serde_json::json!({"tap_os": {"label": "Allow", "timeout": UNTIL_TIMEOUT}}));
        assert_eq!(parse(&written.to_string()).unwrap(), steps);
        for (bad, says) in [
            (r#"[{"tap_os": " "}]"#, "the label the OS gives it"),
            (r#"[{"tap_os": 3}]"#, "tap_os takes a label"),
            (r#"[{"tap_os": {"label": "Allow", "node": "a"}}]"#, "unknown field"),
        ] {
            let problem = parse(bad).unwrap_err();
            assert!(problem.contains(says), "{bad}: {problem}");
        }
    }

    #[test]
    fn window_steps_name_a_window_by_its_title() {
        let steps = parse(
            r#"[{"wait_for_window": "Accounts"},
                {"wait_for_window": {"window": "Accounts", "gone": true, "timeout": 3000}},
                {"close_window": {}},
                {"close_window": {"window": "Accounts"}}]"#,
        )
        .unwrap();
        assert_eq!(steps[0], Step::WaitForWindow(WaitWindow::new("Accounts")));
        assert_eq!(steps[1], Step::WaitForWindow(WaitWindow { window: "Accounts".into(), gone: true, timeout: 3000 }));
        assert_eq!(steps[2], Step::CloseWindow(CloseWindow::default()));
        assert_eq!(steps[3], Step::CloseWindow(CloseWindow { window: Some("Accounts".into()) }));
        let said: Vec<String> = steps.iter().map(Step::describe).collect();
        assert_eq!(
            said,
            [
                r#"wait for window "Accounts""#,
                r#"wait for window "Accounts" to close"#,
                "close window",
                r#"close window "Accounts""#
            ]
        );
        assert!(steps[0].act_form().is_none() && !steps[0].acts());
        assert_eq!(steps[1].duration(), Duration::from_millis(3000));
        assert_eq!(steps[2].act_form(), Some("close_window"));
        assert!(steps[2].acts());
        let written = serde_json::to_value(&steps).unwrap();
        assert_eq!(
            written[0],
            serde_json::json!({"wait_for_window": {"window": "Accounts", "timeout": UNTIL_TIMEOUT}})
        );
        assert_eq!(written[2], serde_json::json!({"close_window": {}}));
        assert_eq!(parse(&written.to_string()).unwrap(), steps);
        for (bad, says) in [
            (r#"[{"wait_for_window": " "}]"#, "say which window"),
            (r#"[{"wait_for_window": 3}]"#, "wait_for_window takes"),
            (r#"[{"wait_for_window": {"window": "A", "timeout": 999999}}]"#, "at most"),
            (r#"[{"close_window": {"window": ""}}]"#, "say which window"),
            (r#"[{"close_window": {"title": "A"}}]"#, "unknown field"),
        ] {
            let problem = parse(bad).unwrap_err();
            assert!(problem.contains(says), "{bad}: {problem}");
        }
    }

    #[test]
    fn idle_waits_ten_seconds_unless_it_says() {
        let steps = parse(r#"[{"idle": {}}, {"idle": {"timeout": 3000}}]"#).unwrap();
        assert_eq!(steps, [Step::Idle(Idle::default()), Step::Idle(Idle { timeout: 3000 })]);
        assert_eq!(steps[0].describe(), "wait for idle");
        assert!(steps[0].act_form().is_none() && !steps[0].acts() && !steps[0].os());
        assert_eq!(steps[1].duration(), Duration::from_millis(3000));
        assert_eq!(serde_json::to_value(&steps[0]).unwrap(), serde_json::json!({"idle": {"timeout": UNTIL_TIMEOUT}}));
        for (bad, says) in [
            (r#"[{"idle": {"timeout": 120001}}]"#, "at most 120000 ms"),
            (r#"[{"idle": {"node": "a"}}]"#, "unknown field"),
        ] {
            let problem = parse(bad).unwrap_err();
            assert!(problem.contains(says), "{bad}: {problem}");
        }
    }

    #[test]
    fn drive_round_trips_through_its_folder() {
        let dir = std::env::temp_dir().join(format!("slate-drive-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(Drive::read(&dir).unwrap(), None);
        let drive = Drive {
            played: 3,
            shots: vec![DriveShot {
                name: "typed".into(),
                shot: Shot {
                    window_id: 9,
                    scale: 2.,
                    width: 800.,
                    height: 500.,
                    image: Some(dir.join("typed.png")),
                    render_error: None,
                    look: None,
                },
            }],
            menus: vec!["menu-bar".into()],
            trees: vec!["start".into()],
            error: Some("step 4 (key \"cmd-?\"): bad".into()),
            look: Some(crate::look::Report { takes: vec!["time".into()], ..Default::default() }),
        };
        drive.write(&dir).unwrap();
        assert_eq!(Drive::read(&dir).unwrap(), Some(drive));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
