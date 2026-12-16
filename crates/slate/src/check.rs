//! What an `expect` step checks once and an `until` step waits for: a
//! condition on the node a target picks, or on how many nodes it picks. No
//! GPUI in here, so the `slate` command can check a tree it read from an
//! app's server the same way an app checks its own.
//!
//! A check is the node, then at most one condition beside it:
//!
//! ```json
//! { "expect": "send" }
//! { "expect": { "node": "send", "is": "enabled" } }
//! { "expect": { "node": "message", "is": "not empty" } }
//! { "expect": { "node": "message", "text": "Hello" } }
//! { "expect": { "node": "message", "text": { "contains": "ell" } } }
//! { "expect": { "node": "status", "text": { "not_matches": "^Load" } } }
//! { "expect": { "node": { "select": "row in #rows" }, "count": { "at_least": 3 } } }
//! { "expect": { "node": "volume", "value": { "between": [20, 40] } } }
//! { "expect": { "node": "unread-badge", "shows": "3" } }
//! { "until": { "node": "send", "is": "enabled", "timeout": 3000 } }
//! ```
//!
//! - `is`: `visible`, `hidden`, `enabled`, a state the tree reports
//!   (`selected`, `checked`, `expanded`, `disabled`, `focused`, `busy`,
//!   `invalid`, `current`) or `empty`, each also as `not …` (`not focused`).
//!   A state other than `enabled`, `disabled` and `focused`, either way, needs
//!   a node the app gave that state.
//! - `text`: the text alone (equals), or one of `equals`, `contains`,
//!   `starts_with`, `matches` (a regex), each also as `not_…`
//!   (`not_contains`). Case counts.
//! - `count`: how many nodes the target matches: a number, or `at_least`,
//!   `at_most`, or `between` two numbers (both in).
//! - `value`: the node's text read as a number: a number (equals), or
//!   `greater`, `less`, or `between` two numbers (both in). Only plain
//!   decimal numbers read (`-3`, `4.5`, `1e3`), so `"40 %"`, `"1,000"` and
//!   `""` fail rather than read as something else.
//! - `shows`: the text drawn in the node's area, read from a shot of the
//!   screen rather than the tree ([`Condition::Shows`]). Only the `slate`
//!   command reads it, over an app's server: [`Check::evaluate`] alone has
//!   no shot, and [`Check::evaluate_with`] takes the reading.
//!
//! With no condition, the check is that some node matches. A node's text is
//! its value when it has one (what a text field holds), else its label.
//!
//! `visible` is one node a person could see: its middle is in the window,
//! not scrolled out of its scroll area and not covered by a node drawn over
//! it, and, given a shot of the window, something is painted in its area
//! ([`Pixels::painted`]). `hidden` is the opposite and needs no node at
//! all: it holds when nothing matches, or nothing that matches is visible.
//! Every other condition but `count` needs the target to pick exactly one
//! node.
//!
//! When a check fails it says what it saw instead ([`Miss`]): the node and
//! its state, text or value, or, when nothing matched, the nodes in the
//! tree that look most like what the target names.

use std::fmt;

use regex::Regex;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::pixels::Pixels;
use crate::tree::{Node, NodeState, Target, Tree};

/// A node and what should hold for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub node: Target,
    pub condition: Condition,
}

/// What should hold for the node a check names.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Condition {
    /// Some node matches.
    #[default]
    Exists,
    /// `is`: a state, or with `not`, its opposite.
    Is { state: State, not: bool },
    /// `text`, and `is: "empty"`.
    Text { test: TextTest, not: bool },
    /// `count`: how many nodes match.
    Count(Count),
    /// `value`: the node's text as a number.
    Value(Number),
    /// `shows`: the text drawn in the node's area contains this, read from
    /// the screen, spaces evened out ([`drawn_holds`]). Case counts.
    Shows(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Visible,
    Hidden,
    Enabled,
    Disabled,
    Focused,
    Checked,
    Selected,
    Expanded,
    Busy,
    Invalid,
    Current,
}

/// The states `is` takes, by name.
pub const STATES: &[(&str, State)] = &[
    ("visible", State::Visible),
    ("hidden", State::Hidden),
    ("enabled", State::Enabled),
    ("disabled", State::Disabled),
    ("focused", State::Focused),
    ("checked", State::Checked),
    ("selected", State::Selected),
    ("expanded", State::Expanded),
    ("busy", State::Busy),
    ("invalid", State::Invalid),
    ("current", State::Current),
];

impl State {
    pub fn name(self) -> &'static str {
        STATES.iter().find(|(_, state)| *state == self).map_or("", |(name, _)| name)
    }

    /// The state the tree reports that this is: none for `visible`, `hidden`
    /// and `enabled`, which aren't fields of their own.
    pub fn node_state(self) -> Option<NodeState> {
        Some(match self {
            State::Visible | State::Hidden | State::Enabled => return None,
            State::Disabled => NodeState::Disabled,
            State::Focused => NodeState::Focused,
            State::Checked => NodeState::Checked,
            State::Selected => NodeState::Selected,
            State::Expanded => NodeState::Expanded,
            State::Busy => NodeState::Busy,
            State::Invalid => NodeState::Invalid,
            State::Current => NodeState::Current,
        })
    }
}

/// A test on a node's text.
#[derive(Clone, Debug)]
pub enum TextTest {
    Equals(String),
    Contains(String),
    StartsWith(String),
    Matches(Regex),
    Empty,
}

impl PartialEq for TextTest {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (TextTest::Equals(a), TextTest::Equals(b))
            | (TextTest::Contains(a), TextTest::Contains(b))
            | (TextTest::StartsWith(a), TextTest::StartsWith(b)) => a == b,
            (TextTest::Matches(a), TextTest::Matches(b)) => a.as_str() == b.as_str(),
            (TextTest::Empty, TextTest::Empty) => true,
            _ => false,
        }
    }
}

const TEXT_TESTS: &[&str] = &["equals", "contains", "starts_with", "matches"];

impl TextTest {
    fn holds(&self, text: &str) -> bool {
        match self {
            TextTest::Equals(wanted) => text == wanted,
            TextTest::Contains(part) => text.contains(part.as_str()),
            TextTest::StartsWith(start) => text.starts_with(start.as_str()),
            TextTest::Matches(regex) => regex.is_match(text),
            TextTest::Empty => text.is_empty(),
        }
    }

    fn key(&self) -> &'static str {
        match self {
            TextTest::Equals(_) => "equals",
            TextTest::Contains(_) => "contains",
            TextTest::StartsWith(_) => "starts_with",
            TextTest::Matches(_) => "matches",
            TextTest::Empty => "empty",
        }
    }

    fn operand(&self) -> &str {
        match self {
            TextTest::Equals(text) | TextTest::Contains(text) | TextTest::StartsWith(text) => text,
            TextTest::Matches(regex) => regex.as_str(),
            TextTest::Empty => "",
        }
    }

    fn read(key: &str, operand: &str) -> Result<Self, String> {
        Ok(match key {
            "equals" => TextTest::Equals(operand.to_owned()),
            "contains" => TextTest::Contains(operand.to_owned()),
            "starts_with" => TextTest::StartsWith(operand.to_owned()),
            "matches" => TextTest::Matches(
                Regex::new(operand).map_err(|error| format!("text matches /{operand}/ isn't a regex: {error}"))?,
            ),
            _ => return Err(format!("text {key:?} isn't a test: {}, or not_ before one", TEXT_TESTS.join(", "))),
        })
    }
}

/// How many nodes match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count {
    Is(usize),
    AtLeast(usize),
    AtMost(usize),
    /// Both ends in.
    Between(usize, usize),
}

impl Count {
    pub fn holds(self, count: usize) -> bool {
        match self {
            Count::Is(wanted) => count == wanted,
            Count::AtLeast(least) => count >= least,
            Count::AtMost(most) => count <= most,
            Count::Between(low, high) => (low..=high).contains(&count),
        }
    }

    fn describe(self) -> String {
        match self {
            Count::Is(wanted) => format!("is {wanted}"),
            Count::AtLeast(least) => format!("is at least {least}"),
            Count::AtMost(most) => format!("is at most {most}"),
            Count::Between(low, high) => format!("is between {low} and {high}"),
        }
    }

    fn read(value: Value) -> Result<Self, String> {
        let whole = |value: &Value| {
            value.as_u64().map(|count| count as usize).ok_or_else(|| format!("count {value} isn't a whole number"))
        };
        if value.is_number() {
            return whole(&value).map(Count::Is);
        }
        let (key, operand) = one_key(value, "count", "a number or {\"at_least\": 3}")?;
        Ok(match key.as_str() {
            "is" => Count::Is(whole(&operand)?),
            "at_least" => Count::AtLeast(whole(&operand)?),
            "at_most" => Count::AtMost(whole(&operand)?),
            "between" => {
                let (low, high) = pair(&operand, "count", whole)?;
                Count::Between(low, high)
            }
            _ => return Err(format!("count {key:?} isn't a test: at_least, at_most or between")),
        })
    }

    fn write(self) -> Value {
        match self {
            Count::Is(wanted) => wanted.into(),
            Count::AtLeast(least) => keyed("at_least", least.into()),
            Count::AtMost(most) => keyed("at_most", most.into()),
            Count::Between(low, high) => keyed("between", Value::from(vec![low, high])),
        }
    }
}

/// A test on a node's text read as a number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Number {
    Is(f64),
    Greater(f64),
    Less(f64),
    /// Both ends in.
    Between(f64, f64),
}

impl Number {
    pub fn holds(self, number: f64) -> bool {
        match self {
            Number::Is(wanted) => (number - wanted).abs() < 1e-9 * wanted.abs().max(1.),
            Number::Greater(than) => number > than,
            Number::Less(than) => number < than,
            Number::Between(low, high) => (low..=high).contains(&number),
        }
    }

    fn describe(self) -> String {
        match self {
            Number::Is(wanted) => format!("is {wanted}"),
            Number::Greater(than) => format!("is greater than {than}"),
            Number::Less(than) => format!("is less than {than}"),
            Number::Between(low, high) => format!("is between {low} and {high}"),
        }
    }

    fn read(value: Value) -> Result<Self, String> {
        let finite = |value: &Value| {
            value.as_f64().filter(|number| number.is_finite()).ok_or_else(|| format!("value {value} isn't a number"))
        };
        if value.is_number() {
            return finite(&value).map(Number::Is);
        }
        let (key, operand) = one_key(value, "value", "a number or {\"greater\": 3}")?;
        Ok(match key.as_str() {
            "is" => Number::Is(finite(&operand)?),
            "greater" => Number::Greater(finite(&operand)?),
            "less" => Number::Less(finite(&operand)?),
            "between" => {
                let (low, high) = pair(&operand, "value", finite)?;
                Number::Between(low, high)
            }
            _ => return Err(format!("value {key:?} isn't a test: greater, less or between")),
        })
    }

    fn write(self) -> Value {
        match self {
            Number::Is(wanted) => wanted.into(),
            Number::Greater(than) => keyed("greater", than.into()),
            Number::Less(than) => keyed("less", than.into()),
            Number::Between(low, high) => keyed("between", Value::from(vec![low, high])),
        }
    }
}

/// Reads text as a number only when it's written as one: digits, at most one
/// point, a sign and an exponent. Not `"40 %"`, `"1,000"`, `"inf"` or `""`.
pub fn number(text: &str) -> Option<f64> {
    let text = text.trim();
    let plain = text.chars().any(|c| c.is_ascii_digit())
        && text.chars().all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'));
    plain.then(|| text.parse::<f64>().ok()).flatten().filter(|number| number.is_finite())
}

/// Why a check didn't hold: what it saw instead, and when no node matched,
/// the nodes that look most like what the target names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Miss {
    pub reason: String,
    pub nearest: Vec<String>,
}

impl fmt::Display for Miss {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.reason, self.nearest_list())
    }
}

impl Miss {
    fn new(reason: String) -> Self {
        Self { reason, nearest: Vec::new() }
    }

    /// The miss of a wait that ran out: `no node is "sent" after 3000 ms;
    /// nearest: ...`.
    pub fn after(&self, ms: u64) -> String {
        format!("{} after {ms} ms{}", self.reason, self.nearest_list())
    }

    fn nearest_list(&self) -> String {
        if self.nearest.is_empty() { String::new() } else { format!("; nearest: {}", self.nearest.join(", ")) }
    }
}

/// The keys a condition is written with, beside the node.
const KEYS: &[&str] = &["is", "text", "count", "value", "shows"];

/// The most nodes a miss lists.
const LIST: usize = 5;

impl Check {
    /// That some node is `node`.
    pub fn exists(node: Target) -> Self {
        Self { node, condition: Condition::Exists }
    }

    /// Whether it holds in `tree`, and if not, what it saw instead. A
    /// `shows` has no shot to read here, so it never holds: see
    /// [`Check::evaluate_with`]. `visible` and `hidden` judge the tree
    /// alone: see [`Check::evaluate_in`].
    pub fn evaluate(&self, tree: &Tree) -> Result<(), Miss> {
        self.condition.evaluate(&self.node, tree)
    }

    /// As [`Check::evaluate`], with `read` giving the text drawn in a node's
    /// area for a `shows`. A problem reading it (no shot, no text
    /// recognition) is `read`'s error, apart from the check's miss.
    pub fn evaluate_with<E>(
        &self,
        tree: &Tree,
        read: impl FnOnce(&Node) -> Result<String, E>,
    ) -> Result<Result<(), Miss>, E> {
        self.condition.evaluate_with(&self.node, tree, read)
    }

    /// Whether checking it reads the screen: a `shows`.
    pub fn reads_screen(&self) -> bool {
        matches!(self.condition, Condition::Shows(_))
    }

    /// Whether it holds in `tree`, with `visible` and `hidden` also asking
    /// that a node be painted in `shot`, a shot of the window taken with
    /// the tree.
    pub fn evaluate_in(&self, tree: &Tree, shot: Option<&Pixels>) -> Result<(), Miss> {
        self.condition.evaluate_in(&self.node, tree, shot)
    }

    /// The state the tree reports that an `is` checks, and whether the node
    /// should be in it: `is not selected` is `(Selected, false)`, and `is
    /// enabled` is `disabled` turned around. None for `visible`, `hidden`
    /// and every condition but `is`. Such a check also looks at the node's
    /// pixels when the slate command plays it
    /// (`docs/visible-state.md#a-state-change-has-to-show`).
    pub fn tree_state(&self) -> Option<(NodeState, bool)> {
        match self.condition {
            Condition::Is { state: State::Enabled, not } => Some((NodeState::Disabled, not)),
            Condition::Is { state, not } => state.node_state().map(|state| (state, !not)),
            _ => None,
        }
    }

    /// How it reads in messages: `"send" is enabled`, `count of row is 3`.
    pub fn describe(&self) -> String {
        self.condition.describe(&self.node)
    }

    /// The target is something a node can match, and a `shows` has text
    /// to look for.
    pub fn check(&self) -> Result<(), String> {
        self.condition.check()?;
        self.node.check()
    }

    /// Reads a check from a step's form, taking out `options` (an `until`'s
    /// `timeout`) to give back beside it. The node is `"send"`, `{"node":
    /// …}`, or what's left of the form once the condition and options are
    /// out: `{"select": "#send", "is": "enabled"}`.
    pub(crate) fn read(value: Value, options: &[&str]) -> Result<(Self, Map<String, Value>), String> {
        let mut form = match value {
            Value::Object(form) => form,
            value => {
                let node = serde_json::from_value(value).map_err(|error| error.to_string())?;
                return Ok((Self::exists(node), Map::new()));
            }
        };
        let own: Map<String, Value> = options.iter().filter_map(|key| form.remove_entry(*key)).collect();
        let condition = Condition::read(&mut form)?;
        let node = match form.remove("node") {
            Some(node) if form.is_empty() => node,
            Some(_) => {
                let extra: Vec<&String> = form.keys().collect();
                return Err(format!(
                    "unknown field {:?}: a check is its node, one of {} and {}",
                    extra[0],
                    KEYS.join(", "),
                    options.join(", ")
                ));
            }
            None => Value::Object(form),
        };
        let node = serde_json::from_value(node).map_err(|error| error.to_string())?;
        Ok((Self { node, condition }, own))
    }

    /// The check as it's written, with `options` beside it.
    pub(crate) fn write(&self, mut form: Map<String, Value>) -> Value {
        if self.condition == Condition::Exists && form.is_empty() {
            return serde_json::to_value(&self.node).unwrap_or_default();
        }
        form.insert("node".into(), serde_json::to_value(&self.node).unwrap_or_default());
        self.condition.write(&mut form);
        Value::Object(form)
    }
}

impl<'de> Deserialize<'de> for Check {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Check::read(Value::deserialize(deserializer)?, &[]).map(|(check, _)| check).map_err(D::Error::custom)
    }
}

impl Serialize for Check {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.write(Map::new()).serialize(serializer)
    }
}

impl Condition {
    /// Takes the condition's key out of a check's form. At most one.
    fn read(form: &mut Map<String, Value>) -> Result<Self, String> {
        let mut given: Vec<(String, Value)> = KEYS.iter().filter_map(|key| form.remove_entry(*key)).collect();
        if given.len() > 1 {
            let keys: Vec<&str> = given.iter().map(|(key, _)| key.as_str()).collect();
            return Err(format!("one condition to a check, not {}", keys.join(" and ")));
        }
        let Some((key, value)) = given.pop() else {
            return Ok(Condition::Exists);
        };
        match key.as_str() {
            "is" => Self::read_is(&value),
            "text" => Self::read_text(value),
            "count" => Count::read(value).map(Condition::Count),
            "shows" => match value {
                Value::String(text) => Ok(Condition::Shows(text)),
                value => Err(format!("shows takes the text drawn in the node, like \"Saved\", not {value}")),
            },
            _ => Number::read(value).map(Condition::Value),
        }
    }

    /// A `shows` has some text to look for: every area contains no text.
    pub fn check(&self) -> Result<(), String> {
        match self {
            Condition::Shows(text) if spaced(text).is_empty() => {
                Err("shows takes the text drawn in the node, like \"Saved\", not empty text".to_owned())
            }
            _ => Ok(()),
        }
    }

    fn read_is(value: &Value) -> Result<Self, String> {
        let words = || {
            let mut names: Vec<&str> = STATES.iter().map(|(name, _)| *name).collect();
            names.push("empty");
            names.join(", ")
        };
        let text = value.as_str().ok_or_else(|| format!("is takes a word ({}), not {value}", words()))?;
        let (not, word) = match text.trim().strip_prefix("not ") {
            Some(word) => (true, word.trim()),
            None => (false, text.trim()),
        };
        if word == "empty" {
            return Ok(Condition::Text { test: TextTest::Empty, not });
        }
        STATES
            .iter()
            .find(|(name, _)| *name == word)
            .map(|(_, state)| Condition::Is { state: *state, not })
            .ok_or_else(|| format!("is {text:?} isn't a state: {}, or not before one", words()))
    }

    fn read_text(value: Value) -> Result<Self, String> {
        if let Value::String(text) = value {
            return Ok(Condition::Text { test: TextTest::Equals(text), not: false });
        }
        let (key, operand) = one_key(value, "text", "the text, or {\"contains\": \"…\"}")?;
        let operand = operand.as_str().ok_or_else(|| format!("text {key} takes text, not {operand}"))?;
        let (not, bare) = match key.strip_prefix("not_") {
            Some(bare) => (true, bare),
            None => (false, key.as_str()),
        };
        Ok(Condition::Text { test: TextTest::read(bare, operand)?, not })
    }

    fn write(&self, form: &mut Map<String, Value>) {
        let not = |not: bool| if not { "not " } else { "" };
        match self {
            Condition::Exists => {}
            Condition::Is { state, not: negated } => {
                form.insert("is".into(), format!("{}{}", not(*negated), state.name()).into());
            }
            Condition::Text { test: TextTest::Empty, not: negated } => {
                form.insert("is".into(), format!("{}empty", not(*negated)).into());
            }
            Condition::Text { test: TextTest::Equals(text), not: false } => {
                form.insert("text".into(), text.clone().into());
            }
            Condition::Text { test, not: negated } => {
                let key = if *negated { format!("not_{}", test.key()) } else { test.key().to_owned() };
                form.insert("text".into(), keyed(&key, test.operand().into()));
            }
            Condition::Count(count) => {
                form.insert("count".into(), count.write());
            }
            Condition::Value(number) => {
                form.insert("value".into(), number.write());
            }
            Condition::Shows(text) => {
                form.insert("shows".into(), text.clone().into());
            }
        }
    }

    /// How a check with this condition reads: `"send" is enabled`.
    pub fn describe(&self, target: &Target) -> String {
        let node = target.describe();
        match self {
            Condition::Exists => node,
            Condition::Is { state, not } => format!("{node} is {}{}", if *not { "not " } else { "" }, state.name()),
            Condition::Text { test: TextTest::Empty, not } => {
                format!("{node} is {}empty", if *not { "not " } else { "" })
            }
            Condition::Text { test, not } => {
                let operand = match test {
                    TextTest::Matches(regex) => format!("/{}/", regex.as_str()),
                    test => format!("{:?}", test.operand()),
                };
                let verb = match (test, not) {
                    (TextTest::Equals(_), false) => "is",
                    (TextTest::Equals(_), true) => "isn't",
                    (TextTest::Contains(_), false) => "contains",
                    (TextTest::Contains(_), true) => "doesn't contain",
                    (TextTest::StartsWith(_), false) => "starts with",
                    (TextTest::StartsWith(_), true) => "doesn't start with",
                    (TextTest::Matches(_), false) => "matches",
                    (_, _) => "doesn't match",
                };
                format!("{node} text {verb} {operand}")
            }
            Condition::Count(count) => format!("count of {node} {}", count.describe()),
            Condition::Value(number) => format!("{node} value {}", number.describe()),
            Condition::Shows(text) => format!("{node} shows {text:?}"),
        }
    }

    /// Whether it holds for `target` in `tree`, and if not, what it saw. A
    /// `shows` never holds here: it needs the screen read
    /// ([`Condition::evaluate_with`]).
    pub fn evaluate(&self, target: &Target, tree: &Tree) -> Result<(), Miss> {
        self.evaluate_with(target, tree, |_| Err(self.unread(target))).unwrap_or_else(Err)
    }

    /// The miss for a `shows` with no way to read the screen.
    fn unread(&self, target: &Target) -> Miss {
        Miss::new(format!(
            "{} reads the screen, which needs the slate command and the app's server",
            self.describe(target)
        ))
    }

    /// As [`Condition::evaluate`], with `read` giving the text drawn in the
    /// node's area for a `shows`. It reads only a node that's [`shows`]n:
    /// one a person couldn't see can't show its text either.
    pub fn evaluate_with<E>(
        &self,
        target: &Target,
        tree: &Tree,
        read: impl FnOnce(&Node) -> Result<String, E>,
    ) -> Result<Result<(), Miss>, E> {
        let Condition::Shows(wanted) = self else {
            return Ok(self.evaluate_in(target, tree, None));
        };
        let found = tree.matching(target);
        let node = match found.as_slice() {
            [node] => *node,
            [] => return Ok(Err(missing(target, tree))),
            _ => return Ok(Err(Miss::new(tree.find(target).err().unwrap_or_default()))),
        };
        let doesnt = format!("{} doesn't show {wanted:?}", target.describe());
        let sight = sight(tree, node, None);
        if sight != Sight::Visible {
            return Ok(Err(Miss::new(format!("{doesnt}: {}", sight.says(node)))));
        }
        let drawn = read(node)?;
        if drawn_holds(&drawn, wanted) {
            return Ok(Ok(()));
        }
        let drawn = spaced(&drawn);
        let reads = if drawn.is_empty() { "nothing".to_owned() } else { format!("{drawn:?}") };
        Ok(Err(Miss::new(format!("{doesnt}: it reads {reads}"))))
    }

    /// Whether a shot of the window could change what the tree alone says,
    /// `held`: only `visible` and `hidden` look at one, and a shot can only
    /// make fewer nodes visible. So `visible` needs one when the tree says
    /// it holds, and `hidden` when the tree says it doesn't.
    pub fn needs_shot(&self, held: bool) -> bool {
        match self {
            Condition::Is { state: state @ (State::Visible | State::Hidden), not } => {
                held == ((*state == State::Visible) != *not)
            }
            _ => false,
        }
    }

    /// Whether it holds for `target` in `tree`, with `visible` and `hidden`
    /// also asking that a node be painted in `shot` when there is one. A
    /// `shows` never holds here: see [`Condition::evaluate_with`].
    pub fn evaluate_in(&self, target: &Target, tree: &Tree, shot: Option<&Pixels>) -> Result<(), Miss> {
        if let Condition::Shows(_) = self {
            return Err(self.unread(target));
        }
        let found = tree.matching(target);
        match self {
            Condition::Exists if found.is_empty() => Err(missing(target, tree)),
            Condition::Exists => Ok(()),
            Condition::Count(count) if count.holds(found.len()) => Ok(()),
            Condition::Count(_) if found.is_empty() => Err(missing(target, tree)),
            Condition::Count(_) => Err(Miss::new(format!(
                "{} {} {}: {}",
                found.len(),
                if found.len() == 1 { "node is" } else { "nodes are" },
                target.describe(),
                list(found.iter().copied())
            ))),
            Condition::Is { state: State::Hidden, not: false } | Condition::Is { state: State::Visible, not: true } => {
                let shown: Vec<&Node> =
                    found.into_iter().filter(|node| sight(tree, node, shot) == Sight::Visible).collect();
                match shown.as_slice() {
                    [] => Ok(()),
                    [node] => Err(Miss::new(format!("{} shows", node.describe()))),
                    many => Err(Miss::new(format!("{} of them show: {}", many.len(), list(many.iter().copied())))),
                }
            }
            condition => {
                let node = match found.as_slice() {
                    [node] => *node,
                    [] => return Err(missing(target, tree)),
                    _ => return Err(Miss::new(tree.find(target).err().unwrap_or_default())),
                };
                condition.on(tree, node, shot)
            }
        }
    }

    /// Whether a condition on one node holds for it.
    fn on(&self, tree: &Tree, node: &Node, shot: Option<&Pixels>) -> Result<(), Miss> {
        let held = match self {
            Condition::Is { state, not } => {
                let on = match state.node_state() {
                    Some(state) => node.state(state),
                    None if *state == State::Enabled => Some(node.enabled),
                    None => Some((sight(tree, node, shot) == Sight::Visible) == (*state == State::Visible)),
                };
                on.is_some_and(|on| on != *not)
            }
            Condition::Text { test, not } => test.holds(text(node)) != *not,
            Condition::Value(wanted) => match number(text(node)) {
                Some(read) => wanted.holds(read),
                None => {
                    let reason = format!("{} has text {:?}, which isn't a number", node.describe(), text(node));
                    return Err(Miss::new(reason));
                }
            },
            Condition::Exists | Condition::Count(_) | Condition::Shows(_) => true,
        };
        if held { Ok(()) } else { Err(Miss::new(seen(tree, node, self, shot))) }
    }
}

/// What a node shows for a condition that didn't hold on it.
fn seen(tree: &Tree, node: &Node, condition: &Condition, shot: Option<&Pixels>) -> String {
    let node_is = |word: &str| format!("{} is {word}", node.describe());
    match condition {
        Condition::Is { state: State::Visible | State::Hidden, .. } => sight(tree, node, shot).says(node),
        Condition::Is { state: State::Enabled | State::Disabled, .. } => {
            node_is(if node.enabled { "enabled" } else { "disabled" })
        }
        Condition::Is { state, .. } => {
            let state = state.node_state().expect("visible, hidden, enabled and disabled are above");
            match node.state(state) {
                Some(true) => node_is(state.name()),
                Some(false) => node_is(&format!("not {}", state.name())),
                None => node_is(state.absent()),
            }
        }
        Condition::Text { .. } if text(node).is_empty() => format!("{} has no text", node.describe()),
        Condition::Text { .. } => format!("{} has text {:?}", node.describe(), text(node)),
        Condition::Value(_) => format!("{} has value {}", node.describe(), text(node).trim()),
        Condition::Exists | Condition::Count(_) | Condition::Shows(_) => node.describe(),
    }
}

/// Text with each run of spaces, tabs and line breaks cut to one space, and
/// none at either end: how `shows` reads what's drawn and what it wants.
pub fn spaced(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether text read from the screen holds what a `shows` wants: it
/// contains it, spaces evened out in both. Case counts.
pub fn drawn_holds(drawn: &str, wanted: &str) -> bool {
    let wanted = spaced(wanted);
    !wanted.is_empty() && spaced(drawn).contains(&wanted)
}

/// A node's text: its value when it has one, else its label.
pub fn text(node: &Node) -> &str {
    node.value.as_deref().or(node.label.as_deref()).unwrap_or_default()
}

/// Whether a node's middle shows: in the window, not scrolled out of a
/// scroll area it's in, and not covered by a node drawn over it.
pub fn shows(tree: &Tree, node: &Node) -> bool {
    sight(tree, node, None) == Sight::Visible
}

/// Whether a person could see a node, and if not, why not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sight {
    Visible,
    /// Its middle is outside the window, or scrolled out of its scroll area.
    OutOfView,
    /// A node drawn over it takes its middle.
    Covered,
    /// Nothing is painted in its area in the shot.
    Unpainted,
}

impl Sight {
    /// How a miss says it: `Button "Send" (id "send") at 10,20 is out of view`.
    fn says(self, node: &Node) -> String {
        let why = match self {
            Sight::Visible => "visible",
            Sight::OutOfView => "out of view",
            Sight::Covered => "covered by something drawn over it",
            Sight::Unpainted => "not painted: its area is one flat colour, the same as around it",
        };
        format!("{} is {why}", node.describe())
    }
}

fn sight(tree: &Tree, node: &Node, shot: Option<&Pixels>) -> Sight {
    let inside = tree.nodes.first().is_none_or(|window| window.frame.contains(node.frame.center()));
    if node.clipped || !inside {
        Sight::OutOfView
    } else if node.covered {
        Sight::Covered
    } else if shot.is_some_and(|shot| !shot.painted(&node.frame)) {
        Sight::Unpainted
    } else {
        Sight::Visible
    }
}

fn list<'a>(nodes: impl ExactSizeIterator<Item = &'a Node>) -> String {
    let more = nodes.len().saturating_sub(LIST);
    let mut text: Vec<String> = nodes.take(LIST).map(Node::describe).collect();
    if more > 0 {
        text.push(format!("and {more} more"));
    }
    text.join(", ")
}

/// The miss when no node matched: the nodes most like what it names.
fn missing(target: &Target, tree: &Tree) -> Miss {
    Miss { reason: format!("no node is {}", target.describe()), nearest: nearest(target, tree) }
}

/// The nodes in `tree` most like what `target` names: an id, label or value
/// close to a word it names, or failing that a role it names. At most
/// [`LIST`], the closest first.
pub fn nearest(target: &Target, tree: &Tree) -> Vec<String> {
    let (words, roles) = target_words(target);
    let mut scored: Vec<(f32, usize, &Node)> = tree
        .all()
        .into_iter()
        .filter(|node| !node.hidden)
        .enumerate()
        .filter_map(|(order, node)| {
            let fields = [node.id.as_deref(), node.label.as_deref(), node.value.as_deref()];
            let named = words
                .iter()
                .flat_map(|word| fields.iter().flatten().map(move |field| likeness(word, field)))
                .fold(0., f32::max);
            let role = roles
                .iter()
                .map(|role| likeness(role, &node.role).max(likeness(role, &node.mac_role)) * 0.5)
                .fold(0., f32::max);
            let score = named.max(role);
            (score >= 0.45).then_some((score, order, node))
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    scored.into_iter().take(LIST).map(|(_, _, node)| node.describe()).collect()
}

/// The words a target names (ids, labels, values) and the roles it names.
fn target_words(target: &Target) -> (Vec<String>, Vec<String>) {
    match target {
        Target::Id(id) => (vec![id.clone()], Vec::new()),
        Target::Match(query) => {
            let words = [&query.id, &query.label].into_iter().flatten().cloned().collect();
            (words, query.role.iter().cloned().collect())
        }
        Target::Select(selector) => selector_words(selector.as_str()),
        Target::Ref(_) => (Vec::new(), Vec::new()),
    }
}

/// The quoted text, `#ids` and bare role words in a selector, roughly: the
/// keywords, property names in `[...]` and `:filters` left out.
fn selector_words(text: &str) -> (Vec<String>, Vec<String>) {
    const KEYWORDS: &[&str] = &["in", "of", "parent", "first", "last", "nth", "nth-last", "odd", "even"];
    let (mut words, mut roles) = (Vec::new(), Vec::new());
    let mut chars = text.chars().peekable();
    let mut depth = 0;
    let quoted = |chars: &mut std::iter::Peekable<std::str::Chars>, close: char| {
        let mut word = String::new();
        while let Some(c) = chars.next() {
            match c {
                '\\' => word.extend(chars.next()),
                c if c == close => break,
                c => word.push(c),
            }
        }
        word
    };
    while let Some(c) = chars.next() {
        match c {
            '"' => words.push(quoted(&mut chars, '"')),
            '/' => {
                quoted(&mut chars, '/');
                while chars.next_if(|c| c.is_ascii_alphabetic()).is_some() {}
            }
            '[' => depth += 1,
            ']' => depth -= 1,
            '#' if chars.peek() == Some(&'"') => {
                chars.next();
                words.push(quoted(&mut chars, '"'));
            }
            '#' | ':' => {
                let mut word = String::new();
                while let Some(&c) = chars.peek().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')) {
                    word.push(c);
                    chars.next();
                }
                if c == '#' {
                    words.push(word);
                }
            }
            c if c.is_alphabetic() => {
                let mut word = String::from(c);
                while let Some(&c) = chars.peek().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')) {
                    word.push(c);
                    chars.next();
                }
                if depth == 0 && !KEYWORDS.contains(&word.as_str()) {
                    roles.push(word);
                }
            }
            _ => {}
        }
    }
    words.retain(|word| !word.is_empty());
    (words, roles)
}

/// How alike two texts are, from 0 to 1, without case or spaces: 1 the
/// same, high when one holds the other, else by how few edits turn one into
/// the other.
fn likeness(a: &str, b: &str) -> f32 {
    let bare = |text: &str| -> Vec<char> {
        text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
    };
    let (a, b) = (bare(a), bare(b));
    if a.is_empty() || b.is_empty() {
        return 0.;
    }
    if a == b {
        return 1.;
    }
    let (short, long) = if a.len() <= b.len() { (&a, &b) } else { (&b, &a) };
    if long.windows(short.len()).any(|window| window == short.as_slice()) {
        return 0.5 + 0.4 * short.len() as f32 / long.len() as f32;
    }
    1. - edits(&a, &b) as f32 / long.len() as f32
}

/// Levenshtein distance.
fn edits(a: &[char], b: &[char]) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let next = (diagonal + usize::from(ca != cb)).min(row[j] + 1).min(row[j + 1] + 1);
            diagonal = row[j + 1];
            row[j + 1] = next;
        }
    }
    row[b.len()]
}

/// A form with exactly one key, like `{"at_least": 3}`.
fn one_key(value: Value, what: &str, shape: &str) -> Result<(String, Value), String> {
    match value {
        Value::Object(form) if form.len() == 1 => Ok(form.into_iter().next().unwrap_or_default()),
        Value::Object(form) if form.len() > 1 => {
            let keys: Vec<&String> = form.keys().collect();
            Err(format!("{what} takes one test, not {keys:?}"))
        }
        value => Err(format!("{what} is {shape}, not {value}")),
    }
}

/// `[low, high]`, low at most high.
fn pair<T: PartialOrd + Copy>(
    value: &Value,
    what: &str,
    read: impl Fn(&Value) -> Result<T, String>,
) -> Result<(T, T), String> {
    match value.as_array().map(Vec::as_slice) {
        Some([low, high]) => {
            let (low, high) = (read(low)?, read(high)?);
            if low > high {
                return Err(format!("{what} between {value}: the low end comes first"));
            }
            Ok((low, high))
        }
        _ => Err(format!("{what} between takes two numbers, [low, high], not {value}")),
    }
}

fn keyed(key: &str, value: Value) -> Value {
    Value::Object(Map::from_iter([(key.to_owned(), value)]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Frame;

    fn node(role: &str, id: &str, label: Option<&str>, value: Option<&str>) -> Node {
        Node {
            role: role.into(),
            mac_role: role.into(),
            id: Some(id.into()),
            label: label.map(Into::into),
            value: value.map(Into::into),
            frame: Frame { x: 10., y: 20., width: 100., height: 20. },
            enabled: true,
            ..Node::default()
        }
    }

    /// A window with a form: a field, a button, a checkbox, a slider, a
    /// badge, a list of rows (one selected, one scrolled out of view), a
    /// hidden panel.
    fn window() -> Tree {
        let mut message = node("TextInput", "message", Some("Message"), Some("Hello there"));
        message.focused = true;
        let mut send = node("Button", "send", Some("Send"), None);
        send.enabled = false;
        let mut remember = node("CheckBox", "remember", Some("Remember me"), None);
        remember.checked = Some(true);
        let volume = node("Slider", "volume", Some("Volume"), Some("40"));
        let badge = node("Label", "unread", Some("3"), None);
        let empty = node("TextInput", "search", Some("Search"), Some(""));
        let percent = node("Label", "progress", Some("40 %"), None);
        let mut rows: Vec<Node> =
            (1..=4).map(|n| node("Row", &format!("row-{n}"), Some(&format!("Row {n}")), None)).collect();
        rows[1].selected = Some(true);
        rows[0].selected = Some(false);
        rows[3].clipped = true;
        let mut list = node("List", "rows", Some("Rows"), None);
        list.children = rows;
        let mut panel = node("Group", "panel", Some("Settings"), None);
        panel.hidden = true;
        let mut root = node("Window", "window", None, None);
        root.frame = Frame { x: 0., y: 0., width: 800., height: 600. };
        root.children = vec![message, send, remember, volume, badge, empty, percent, list, panel];
        Tree { nodes: vec![root] }
    }

    fn check(json: &str) -> Check {
        let check: Check = serde_json::from_str(json).unwrap_or_else(|error| panic!("{json}: {error}"));
        check.check().unwrap();
        check
    }

    fn holds(json: &str) {
        let check = check(json);
        if let Err(miss) = check.evaluate(&window()) {
            panic!("{json} ({}) should hold: {miss}", check.describe());
        }
    }

    fn misses(json: &str) -> String {
        let check = check(json);
        match check.evaluate(&window()) {
            Ok(()) => panic!("{json} ({}) should not hold", check.describe()),
            Err(miss) => miss.to_string(),
        }
    }

    #[test]
    fn a_node_is_there_or_not() {
        holds(r#""send""#);
        holds(r#"{"node": "send"}"#);
        holds(r#"{"select": "row in #rows"}"#);
        assert!(misses(r#""archive""#).starts_with(r#"no node is "archive""#));
        // A hidden node matches only when the selector asks for it.
        assert!(misses(r#""panel""#).starts_with(r#"no node is "panel""#));
        holds(r##"{"select": "#panel[hidden]"}"##);
    }

    #[test]
    fn visible_and_hidden() {
        holds(r#"{"node": "send", "is": "visible"}"#);
        holds(r#"{"node": "row-3", "is": "not hidden"}"#);
        let clipped = misses(r#"{"node": "row-4", "is": "visible"}"#);
        assert_eq!(clipped, r#"Row "Row 4" (id "row-4") at 10,20 is out of view"#);
        holds(r#"{"node": "row-4", "is": "hidden"}"#);
        holds(r#"{"node": "row-4", "is": "not visible"}"#);
        // Hidden needs no node at all.
        holds(r#"{"node": "archive", "is": "hidden"}"#);
        holds(r#"{"node": "panel", "is": "hidden"}"#);
        assert_eq!(misses(r#"{"node": "send", "is": "hidden"}"#), r#"Button "Send" (id "send") at 10,20 shows"#);
        let rows = misses(r#"{"node": {"select": "row"}, "is": "hidden"}"#);
        assert!(rows.starts_with(r#"3 of them show: Row "Row 1""#), "{rows}");
        // Visible needs one node.
        assert!(misses(r#"{"node": "archive", "is": "visible"}"#).starts_with("no node is"));
        assert!(misses(r#"{"node": {"select": "row"}, "is": "visible"}"#).starts_with("4 nodes are row"));
        // A node outside the window doesn't show either.
        let mut tree = window();
        tree.nodes[0].children[1].frame.y = 900.;
        let outside = check(r#"{"node": "send", "is": "visible"}"#).evaluate(&tree).unwrap_err();
        assert!(outside.reason.ends_with("is out of view"), "{outside}");
    }

    #[test]
    fn a_covered_node_isnt_visible() {
        let mut tree = window();
        tree.nodes[0].children[1].covered = true;
        let covered = check(r#"{"node": "send", "is": "visible"}"#).evaluate(&tree).unwrap_err();
        assert_eq!(covered.reason, r#"Button "Send" (id "send") at 10,20 is covered by something drawn over it"#);
        assert!(check(r#"{"node": "send", "is": "hidden"}"#).evaluate(&tree).is_ok());
        assert!(!shows(&tree, tree.find(&Target::Id("send".into())).unwrap()));
    }

    /// An 800 × 600 shot of a flat panel with the badge (`unread`, at
    /// 10,20, 100 × 20) drawn in blue when `badge` says so.
    fn panel(badge: bool) -> Pixels {
        let mut rgba = Vec::new();
        for y in 0..600 {
            for x in 0..800 {
                let drawn = badge && (10..110).contains(&x) && (20..40).contains(&y);
                rgba.extend(if drawn { [20, 90, 200, 255] } else { [240, 240, 240, 255] });
            }
        }
        Pixels::new(800, 600, rgba).unwrap()
    }

    #[test]
    fn a_node_with_nothing_painted_isnt_visible() {
        let tree = window();
        let visible = check(r#"{"node": "unread", "is": "visible"}"#);
        let hidden = check(r#"{"node": "unread", "is": "hidden"}"#);
        assert!(visible.evaluate_in(&tree, Some(&panel(true))).is_ok());
        let flat = visible.evaluate_in(&tree, Some(&panel(false))).unwrap_err();
        assert_eq!(
            flat.reason,
            r#"Label "3" (id "unread") at 10,20 is not painted: its area is one flat colour, the same as around it"#
        );
        assert!(hidden.evaluate_in(&tree, Some(&panel(false))).is_ok());
        assert!(hidden.evaluate_in(&tree, Some(&panel(true))).is_err());
        // Without a shot, the tree alone says.
        assert!(visible.evaluate_in(&tree, None).is_ok());
    }

    #[test]
    fn only_visible_and_hidden_need_a_shot_and_only_when_it_could_change_the_answer() {
        let needs = |json: &str, held: bool| check(json).condition.needs_shot(held);
        assert!(needs(r#"{"node": "send", "is": "visible"}"#, true));
        assert!(!needs(r#"{"node": "send", "is": "visible"}"#, false));
        assert!(needs(r#"{"node": "send", "is": "not hidden"}"#, true));
        assert!(needs(r#"{"node": "send", "is": "hidden"}"#, false));
        assert!(!needs(r#"{"node": "send", "is": "hidden"}"#, true));
        assert!(needs(r#"{"node": "send", "is": "not visible"}"#, false));
        assert!(!needs(r#"{"node": "send", "is": "enabled"}"#, true));
        assert!(!needs(r#""send""#, true));
    }

    #[test]
    fn enabled_and_disabled() {
        holds(r#"{"node": "message", "is": "enabled"}"#);
        holds(r#"{"node": "send", "is": "disabled"}"#);
        holds(r#"{"node": "send", "is": "not enabled"}"#);
        holds(r#"{"node": "message", "is": "not disabled"}"#);
        assert_eq!(misses(r#"{"node": "send", "is": "enabled"}"#), r#"Button "Send" (id "send") at 10,20 is disabled"#);
        assert!(misses(r#"{"node": "message", "is": "disabled"}"#).ends_with("is enabled"));
    }

    #[test]
    fn focused_checked_and_selected() {
        holds(r#"{"node": "message", "is": "focused"}"#);
        holds(r#"{"node": "send", "is": "not focused"}"#);
        assert!(misses(r#"{"node": "send", "is": "focused"}"#).ends_with("is not focused"));
        assert!(misses(r#"{"node": "message", "is": "not focused"}"#).ends_with("is focused"));

        holds(r#"{"node": "remember", "is": "checked"}"#);
        assert!(misses(r#"{"node": "remember", "is": "not checked"}"#).ends_with("is checked"));
        assert!(misses(r#"{"node": "send", "is": "checked"}"#).ends_with("is not something that checks"));
        // Either way, a state needs a node the app gave it.
        assert!(misses(r#"{"node": "send", "is": "not checked"}"#).ends_with("is not something that checks"));

        holds(r#"{"node": "row-2", "is": "selected"}"#);
        holds(r#"{"node": "row-1", "is": "not selected"}"#);
        holds(r#"{"node": {"select": "row[selected]"}, "is": "selected"}"#);
        assert!(misses(r#"{"node": "row-1", "is": "selected"}"#).ends_with("is not selected"));
        assert!(misses(r#"{"node": "row-3", "is": "selected"}"#).ends_with("not something that selects"));
    }

    #[test]
    fn expanded_busy_invalid_and_current() {
        let mut tree = window();
        let form = &mut tree.nodes[0].children;
        form[0].invalid = Some(true);
        form[7].expanded = Some(false);
        form[7].busy = Some(true);
        form[7].children[1].current = Some(true);
        form[7].children[0].current = Some(false);
        let on = |json: &str| check(json).evaluate(&tree).map_err(|miss| miss.to_string());
        assert_eq!(on(r#"{"node": "message", "is": "invalid"}"#), Ok(()));
        assert_eq!(on(r#"{"node": "rows", "is": "not expanded"}"#), Ok(()));
        assert_eq!(on(r#"{"node": "rows", "is": "busy"}"#), Ok(()));
        assert_eq!(on(r#"{"node": "row-2", "is": "current"}"#), Ok(()));
        assert_eq!(on(r#"{"node": "row-1", "is": "not current"}"#), Ok(()));
        assert!(on(r#"{"node": "rows", "is": "expanded"}"#).unwrap_err().contains("is not expanded"));
        assert!(on(r#"{"node": "row-1", "is": "current"}"#).unwrap_err().contains("is not current"));
        assert!(on(r#"{"node": "send", "is": "not busy"}"#).unwrap_err().contains("not something that reports busy"));
        assert!(on(r#"{"node": "send", "is": "invalid"}"#).unwrap_err().contains("not something that validates"));
        assert!(on(r#"{"node": "send", "is": "expanded"}"#).unwrap_err().contains("not something that expands"));
        assert!(on(r#"{"node": "row-3", "is": "current"}"#).unwrap_err().contains("not something that can be current"));
        assert_eq!(check(r#"{"node": "rows", "is": "not busy"}"#).describe(), r#""rows" is not busy"#);
    }

    #[test]
    fn text_equals_contains_and_starts_with() {
        holds(r#"{"node": "message", "text": "Hello there"}"#);
        holds(r#"{"node": "message", "text": {"equals": "Hello there"}}"#);
        holds(r#"{"node": "message", "text": {"not_equals": "Hello"}}"#);
        holds(r#"{"node": "message", "text": {"contains": "lo th"}}"#);
        holds(r#"{"node": "message", "text": {"not_contains": "hello"}}"#);
        holds(r#"{"node": "message", "text": {"starts_with": "Hell"}}"#);
        holds(r#"{"node": "message", "text": {"not_starts_with": "there"}}"#);
        // A node without a value reads its label.
        holds(r#"{"node": "send", "text": "Send"}"#);
        let wrong = misses(r#"{"node": "message", "text": "Hello"}"#);
        assert_eq!(wrong, r#"TextInput "Message" (id "message") at 10,20 has text "Hello there""#);
        assert!(
            misses(r#"{"node": "message", "text": {"not_equals": "Hello there"}}"#)
                .ends_with(r#"has text "Hello there""#)
        );
        assert!(misses(r#"{"node": "message", "text": {"contains": "bye"}}"#).ends_with(r#"has text "Hello there""#));
        assert!(misses(r#"{"node": "message", "text": {"not_contains": "there"}}"#).contains("has text"));
        assert!(misses(r#"{"node": "message", "text": {"starts_with": "there"}}"#).contains("has text"));
        assert!(misses(r#"{"node": "message", "text": {"not_starts_with": "Hello"}}"#).contains("has text"));
    }

    #[test]
    fn text_matches_a_regex() {
        holds(r#"{"node": "message", "text": {"matches": "^Hel+o\\s"}}"#);
        holds(r#"{"node": "message", "text": {"not_matches": "^there"}}"#);
        holds(r#"{"node": "message", "text": {"matches": "(?i)HELLO"}}"#);
        assert!(misses(r#"{"node": "message", "text": {"matches": "^\\d+$"}}"#).ends_with(r#"has text "Hello there""#));
        assert!(misses(r#"{"node": "message", "text": {"not_matches": "there$"}}"#).contains("has text"));
    }

    #[test]
    fn text_is_empty_or_not() {
        holds(r#"{"node": "search", "is": "empty"}"#);
        holds(r#"{"node": "message", "is": "not empty"}"#);
        holds(r#"{"node": "search", "text": ""}"#);
        assert!(misses(r#"{"node": "message", "is": "empty"}"#).ends_with(r#"has text "Hello there""#));
        assert_eq!(
            misses(r#"{"node": "search", "is": "not empty"}"#),
            r#"TextInput "Search" (id "search") at 10,20 has no text"#
        );
    }

    #[test]
    fn counts() {
        let rows = r#"{"select": "row in #rows"}"#;
        holds(&format!(r#"{{"node": {rows}, "count": 4}}"#));
        holds(&format!(r#"{{"node": {rows}, "count": {{"is": 4}}}}"#));
        holds(&format!(r#"{{"node": {rows}, "count": {{"at_least": 4}}}}"#));
        holds(&format!(r#"{{"node": {rows}, "count": {{"at_most": 4}}}}"#));
        holds(&format!(r#"{{"node": {rows}, "count": {{"between": [2, 4]}}}}"#));
        holds(r#"{"node": "archive", "count": 0}"#);
        holds(r#"{"node": "archive", "count": {"at_most": 0}}"#);
        let few = misses(&format!(r#"{{"node": {rows}, "count": {{"at_least": 5}}}}"#));
        assert!(few.starts_with(r#"4 nodes are row in #rows: Row "Row 1" (id "row-1")"#), "{few}");
        assert!(misses(&format!(r#"{{"node": {rows}, "count": {{"at_most": 3}}}}"#)).starts_with("4 nodes are"));
        assert!(misses(&format!(r#"{{"node": {rows}, "count": {{"between": [5, 9]}}}}"#)).starts_with("4 nodes are"));
        assert!(misses(&format!(r#"{{"node": {rows}, "count": 3}}"#)).starts_with("4 nodes are"));
        assert_eq!(
            misses(r#"{"node": "send", "count": 2}"#),
            r#"1 node is "send": Button "Send" (id "send") at 10,20"#
        );
        assert!(misses(r#"{"node": "rows-9", "count": 1}"#).starts_with(r#"no node is "rows-9"; nearest:"#));
        // Lists five, then says how many more.
        let mut tree = window();
        let row = tree.nodes[0].children[7].children[0].clone();
        tree.nodes[0].children[7].children.extend(std::iter::repeat_n(row, 4));
        let many = check(&format!(r#"{{"node": {rows}, "count": 2}}"#)).evaluate(&tree).unwrap_err();
        assert!(many.reason.starts_with("8 nodes are") && many.reason.ends_with("and 3 more"), "{many}");
    }

    #[test]
    fn numeric_values() {
        holds(r#"{"node": "volume", "value": 40}"#);
        holds(r#"{"node": "volume", "value": {"is": 40.0}}"#);
        holds(r#"{"node": "volume", "value": {"greater": 39.5}}"#);
        holds(r#"{"node": "volume", "value": {"less": 41}}"#);
        holds(r#"{"node": "volume", "value": {"between": [40, 40]}}"#);
        // A label that's a number reads too.
        holds(r#"{"node": "unread", "value": 3}"#);
        assert_eq!(
            misses(r#"{"node": "volume", "value": {"greater": 40}}"#),
            r#"Slider "Volume" (id "volume") at 10,20 has value 40"#
        );
        assert!(misses(r#"{"node": "volume", "value": {"less": 40}}"#).ends_with("has value 40"));
        assert!(misses(r#"{"node": "volume", "value": {"between": [0, 39]}}"#).ends_with("has value 40"));
        assert!(misses(r#"{"node": "volume", "value": 41}"#).ends_with("has value 40"));
        // Strict: no units, separators or empty text.
        let percent = misses(r#"{"node": "progress", "value": 40}"#);
        assert!(percent.ends_with(r#"has text "40 %", which isn't a number"#), "{percent}");
        assert!(misses(r#"{"node": "search", "value": 0}"#).ends_with(r#"has text "", which isn't a number"#));
        assert!(misses(r#"{"node": "message", "value": {"greater": 0}}"#).contains("isn't a number"));
    }

    #[test]
    fn numbers_read_strictly() {
        for (text, read) in [("40", 40.), (" -3 ", -3.), ("4.5", 4.5), ("+2", 2.), ("1e3", 1000.), (".5", 0.5)] {
            assert_eq!(number(text), Some(read), "{text}");
        }
        for text in ["", " ", "40 %", "1,000", "$3", "inf", "NaN", "1e", "--1", "3.4.5", "e5", "0x10", "1_000"] {
            assert_eq!(number(text), None, "{text}");
        }
    }

    #[test]
    fn one_node_for_a_condition_on_a_node() {
        let rows = misses(r#"{"node": {"select": "row"}, "text": "Row 1"}"#);
        assert!(rows.starts_with("4 nodes are row: "), "{rows}");
        let missing = misses(r#"{"node": "sned", "is": "enabled"}"#);
        assert!(missing.starts_with(r#"no node is "sned"; nearest: Button "Send" (id "send")"#), "{missing}");
    }

    #[test]
    fn a_miss_lists_the_nearest_nodes() {
        let tree = window();
        // A typo in an id finds the id.
        assert_eq!(nearest(&check(r#""mesage""#).node, &tree)[0], r#"TextInput "Message" (id "message") at 10,20"#);
        // Part of a label finds the label.
        let remember = nearest(&check(r#"{"label": "Remember"}"#).node, &tree);
        assert_eq!(remember[0], r#"CheckBox "Remember me" (id "remember") at 10,20"#);
        // A selector's quoted text and ids count; its keywords don't.
        let send = nearest(&check(r#"{"select": "button \"Sendd\" in #rows first"}"#).node, &tree);
        assert_eq!(send[..2], [r#"List "Rows" (id "rows") at 10,20"#, r#"Button "Send" (id "send") at 10,20"#]);
        // A role alone finds nodes of that role, but never hidden ones.
        let groups = nearest(&check(r#"{"select": "list \"Inbox\""}"#).node, &tree);
        assert!(groups.iter().any(|node| node.starts_with("List")), "{groups:?}");
        assert!(nearest(&check(r#""settings""#).node, &tree).is_empty());
        // Nothing like it, nothing listed.
        assert!(nearest(&check(r#""zzzzqqq""#).node, &tree).is_empty());
        assert_eq!(misses(r#""zzzzqqq""#), r#"no node is "zzzzqqq""#);
        assert!(nearest(&check(r#""row-9""#).node, &tree).len() <= LIST);
    }

    #[test]
    fn selector_words_leave_out_keywords_and_properties() {
        let (words, roles) =
            selector_words(r##"row "Inbox" in #"my list" > button[label="Go"]:has(#dot) first, #a-b"##);
        assert_eq!(words, ["Inbox", "my list", "Go", "dot", "a-b"]);
        assert_eq!(roles, ["row", "button"]);
        let (words, roles) = selector_words(r#"label /Se.d/i nth 2"#);
        assert!(words.is_empty());
        assert_eq!(roles, ["label"]);
    }

    #[test]
    fn checks_read_and_write_back() {
        for json in [
            r#""send""#,
            r#"{"node":"send","is":"enabled"}"#,
            r#"{"node":"send","is":"not focused"}"#,
            r#"{"node":"search","is":"empty"}"#,
            r#"{"node":"search","is":"not empty"}"#,
            r#"{"node":"message","text":"Hi"}"#,
            r#"{"node":"message","text":{"not_equals":"Hi"}}"#,
            r#"{"node":"message","text":{"contains":"i"}}"#,
            r#"{"node":"message","text":{"not_starts_with":"H"}}"#,
            r#"{"node":"message","text":{"matches":"^H\\w"}}"#,
            r#"{"node":{"select":"row"},"count":3}"#,
            r#"{"node":{"select":"row"},"count":{"between":[1,3]}}"#,
            r#"{"node":"volume","value":{"greater":2.5}}"#,
            r#"{"node":"volume","value":{"between":[1.0,3.0]}}"#,
        ] {
            let check = check(json);
            assert_eq!(serde_json::to_string(&check).unwrap(), json);
        }
        // The node may be the rest of the form.
        assert_eq!(
            check(r##"{"select": "#send", "is": "enabled"}"##),
            check(r##"{"node": {"select": "#send"}, "is": "enabled"}"##)
        );
        assert_eq!(
            check(r#"{"label": "Send", "is": "enabled"}"#),
            check(r#"{"node": {"label": "Send"}, "is": "enabled"}"#)
        );
    }

    #[test]
    fn describes_each_condition() {
        for (json, described) in [
            (r#""send""#, r#""send""#),
            (r#"{"node": "send", "is": "not enabled"}"#, r#""send" is not enabled"#),
            (r#"{"node": "m", "is": "empty"}"#, r#""m" is empty"#),
            (r#"{"node": "m", "text": "Hi"}"#, r#""m" text is "Hi""#),
            (r#"{"node": "m", "text": {"not_equals": "Hi"}}"#, r#""m" text isn't "Hi""#),
            (r#"{"node": "m", "text": {"contains": "Hi"}}"#, r#""m" text contains "Hi""#),
            (r#"{"node": "m", "text": {"not_contains": "Hi"}}"#, r#""m" text doesn't contain "Hi""#),
            (r#"{"node": "m", "text": {"starts_with": "Hi"}}"#, r#""m" text starts with "Hi""#),
            (r#"{"node": "m", "text": {"not_starts_with": "Hi"}}"#, r#""m" text doesn't start with "Hi""#),
            (r#"{"node": "m", "text": {"matches": "^H"}}"#, r#""m" text matches /^H/"#),
            (r#"{"node": "m", "text": {"not_matches": "^H"}}"#, r#""m" text doesn't match /^H/"#),
            (r#"{"node": {"select": "row"}, "count": {"at_least": 2}}"#, "count of row is at least 2"),
            (r#"{"node": {"select": "row"}, "count": {"at_most": 2}}"#, "count of row is at most 2"),
            (r#"{"node": {"select": "row"}, "count": {"between": [1, 2]}}"#, "count of row is between 1 and 2"),
            (r#"{"node": "v", "value": 4}"#, r#""v" value is 4"#),
            (r#"{"node": "v", "value": {"greater": 4}}"#, r#""v" value is greater than 4"#),
            (r#"{"node": "v", "value": {"less": 4}}"#, r#""v" value is less than 4"#),
            (r#"{"node": "v", "value": {"between": [1, 4.5]}}"#, r#""v" value is between 1 and 4.5"#),
        ] {
            assert_eq!(check(json).describe(), described, "{json}");
        }
    }

    #[test]
    fn refuses_checks_that_dont_read() {
        for (json, wanted) in [
            (r#"{"node": "a", "is": "shiny"}"#, "isn't a state"),
            (r#"{"node": "a", "is": 3}"#, "is takes a word"),
            (r#"{"node": "a", "is": "enabled", "text": "x"}"#, "one condition to a check, not is and text"),
            (r#"{"node": "a", "text": {"has": "x"}}"#, "isn't a test"),
            (r#"{"node": "a", "text": {"contains": 3}}"#, "takes text"),
            (r#"{"node": "a", "text": {"contains": "x", "equals": "y"}}"#, "one test"),
            (r#"{"node": "a", "text": 3}"#, "text is the text"),
            (r#"{"node": "a", "text": {"matches": "(unclosed"}}"#, "isn't a regex"),
            (r#"{"node": "a", "count": -1}"#, "isn't a whole number"),
            (r#"{"node": "a", "count": 1.5}"#, "isn't a whole number"),
            (r#"{"node": "a", "count": {"between": [5, 2]}}"#, "the low end comes first"),
            (r#"{"node": "a", "count": {"between": [5]}}"#, "two numbers"),
            (r#"{"node": "a", "count": {"over": 2}}"#, "isn't a test"),
            (r#"{"node": "a", "value": "40"}"#, "value is a number"),
            (r#"{"node": "a", "value": {"greater": "x"}}"#, "isn't a number"),
            (r#"{"node": "a", "value": {"between": [3, 1]}}"#, "the low end comes first"),
            (r#"{"node": "a", "valu": 3}"#, "unknown field \"valu\""),
            (r#"{"is": "enabled"}"#, "say which node"),
        ] {
            let read: Result<Check, _> = serde_json::from_str(json);
            let problem = match read {
                Ok(check) => check.check().unwrap_err(),
                Err(error) => error.to_string(),
            };
            assert!(problem.contains(wanted), "{json}: {problem}");
        }
    }
    /// Checks a `shows` with `drawn` as the text read from every node's area.
    fn shows_with(json: &str, drawn: &str) -> Result<(), String> {
        let check = check(json);
        let read = |_: &Node| Ok::<_, ()>(drawn.to_owned());
        check.evaluate_with(&window(), read).unwrap().map_err(|miss| miss.to_string())
    }

    #[test]
    fn shows_reads_the_drawn_text_and_says_what_it_read() {
        assert_eq!(shows_with(r#"{"node": "unread", "shows": "3"}"#, "3"), Ok(()));
        // Contained, spaces evened out on both sides; case counts.
        assert_eq!(shows_with(r#"{"node": "send", "shows": "Saved  now"}"#, "All\nSaved now  ✓"), Ok(()));
        let miss = shows_with(r#"{"node": "send", "shows": "saved"}"#, "Saved");
        assert_eq!(miss.unwrap_err(), r#""send" doesn't show "saved": it reads "Saved""#);
        let miss = shows_with(r#"{"node": "unread", "shows": "3"}"#, " \n ");
        assert_eq!(miss.unwrap_err(), r#""unread" doesn't show "3": it reads nothing"#);
    }

    #[test]
    fn shows_reads_only_one_node_a_person_could_see() {
        let out = shows_with(r#"{"node": "row-4", "shows": "Row 4"}"#, "Row 4").unwrap_err();
        assert_eq!(out, r#""row-4" doesn't show "Row 4": Row "Row 4" (id "row-4") at 10,20 is out of view"#);
        assert!(shows_with(r#"{"node": "gone", "shows": "x"}"#, "x").unwrap_err().starts_with(r#"no node is "gone""#));
        let many = shows_with(r#"{"select": "row in #rows", "shows": "Row"}"#, "Row").unwrap_err();
        assert!(many.contains("row in #rows"), "{many}");
        // The read isn't made for a node it can't judge.
        let check = check(r#"{"node": "row-4", "shows": "x"}"#);
        let read = |_: &Node| -> Result<String, ()> { panic!("read a node out of view") };
        assert!(check.evaluate_with(&window(), read).unwrap().is_err());
    }

    #[test]
    fn shows_needs_text_and_a_shot() {
        let check: Check = serde_json::from_str(r#"{"node": "unread", "shows": " "}"#).unwrap();
        assert!(check.check().unwrap_err().contains("not empty text"));
        let error = serde_json::from_str::<Check>(r#"{"node": "unread", "shows": 3}"#).unwrap_err().to_string();
        assert!(error.contains("shows takes the text drawn in the node"), "{error}");
        // Without a shot to read, as in an app playing its own steps, it never holds.
        let miss = misses(r#"{"node": "unread", "shows": "3"}"#);
        assert!(miss.contains("reads the screen, which needs the slate command"), "{miss}");
        // It writes back as it reads.
        let json = r#"{"node":"unread","shows":"3"}"#;
        assert_eq!(serde_json::to_string(&check_json(json)).unwrap(), json);
        assert_eq!(check_json(json).describe(), r#""unread" shows "3""#);
        assert!(check_json(json).reads_screen());
    }

    fn check_json(json: &str) -> Check {
        serde_json::from_str(json).unwrap()
    }
}
