//! `slate record`: what a person does in the app, written as `.slate` lines.
//! A click, a run of typing, a key, a scroll and a drag each become a line
//! that names the node with the selector `slate pick` shows ([`crate::name`]),
//! or a point where there's no node. An option-click adds a check on the
//! node instead of reaching the app ([`check`]). No GPUI in here: the app
//! side (`record.rs`) reads the tree as each event comes and hands it over.
//!
//! A phone's touches ([`Recorder::lift`]) are taps, long presses and drags,
//! and its typing comes as the focused field's text changing
//! ([`Recorder::text`]): `tap #add`, `type "Ada" into #name`.
//!
//! The lines wait by settling, never by time: every step that acts already
//! waits for the app to settle, so the only wait is the first line, for the
//! node the first step acts on.

use std::time::Duration;

use crate::name::{self, quote};
use crate::steps::{Button, Modifiers};
use crate::tree::{Frame, Node, NodeState, Tree};

/// How far the pointer goes with a button held before a press is a drag, in
/// points.
const DRAG_AFTER: f32 = 4.;
/// How far off a node's middle (in % of it) a click on a node that isn't a
/// control says where in it it landed.
const OFF_MIDDLE: f32 = 25.;
/// The points of a wheel line, for a sideways scroll by lines.
const LINE: f32 = 20.;
/// How long a finger stays down before a touch is a long press: Flutter's
/// `kLongPressTimeout`.
pub const LONG_PRESS_AFTER: Duration = Duration::from_millis(500);

/// Where the pointer was, with the node under it named from the tree read
/// then.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub at: (f32, f32),
    pub node: Option<Aimed>,
}

/// A node a pointer event landed on.
#[derive(Clone, Debug, PartialEq)]
pub struct Aimed {
    pub selector: String,
    pub frame: Frame,
    /// A slider, where how far along it a click lands is what it does.
    pub along: bool,
    /// A control, which a click anywhere on does the same.
    pub control: bool,
    /// It has a press action, so a tap replays as one.
    pub press: bool,
    /// It has a long press action.
    pub long_press: bool,
}

impl Spot {
    /// The node under `at`, as a click there would land on it.
    pub fn of(tree: &Tree, at: (f32, f32)) -> Spot {
        Spot { at, node: tree.hit(at).map(|node| aimed(tree, node)) }
    }

    /// What a scroll at `at` goes over: the nearest list or scroll area the
    /// node under it is in (or is), else that node.
    pub fn of_scroll(tree: &Tree, at: (f32, f32)) -> Spot {
        let Some(hit) = tree.hit(at) else {
            return Spot { at, node: None };
        };
        let mut path = path_to(tree, hit);
        // Never the window itself.
        if !path.is_empty() {
            path.remove(0);
        }
        let area = path.iter().rev().find(|node| node.scrolls() || node.holds_rows()).copied().unwrap_or(hit);
        Spot { at, node: Some(Aimed { along: false, control: true, ..aimed(tree, area) }) }
    }

    /// The place a step on it names: the node, how far along or where in it
    /// when that matters, else the point.
    pub fn place(&self) -> String {
        let (x, y) = self.at;
        let Some(node) = &self.node else {
            return format!("at {}, {}", number(x), number(y));
        };
        let frame = &node.frame;
        if frame.width <= 0. || frame.height <= 0. {
            return node.selector.clone();
        }
        let across = ((x - frame.x) / frame.width * 100.).clamp(0., 100.);
        let down = ((y - frame.y) / frame.height * 100.).clamp(0., 100.);
        if node.along {
            let along = if frame.width >= frame.height { across } else { 100. - down };
            return format!("{} at {}%", node.selector, along.round());
        }
        if !node.control && ((across - 50.).abs() > OFF_MIDDLE || (down - 50.).abs() > OFF_MIDDLE) {
            return format!("{} at {}%, {}%", node.selector, across.round(), down.round());
        }
        node.selector.clone()
    }
}

fn aimed(tree: &Tree, node: &Node) -> Aimed {
    Aimed {
        selector: name::name(tree, node).selector,
        frame: node.frame,
        along: is_role(node, &["slider", "scrollbar"]),
        control: name::is_control(node),
        press: node.actions.iter().any(|action| action == "press"),
        long_press: node.actions.iter().any(|action| action == "long_press"),
    }
}

/// The nodes from the top of the tree down to `node`, `node` included.
fn path_to<'a>(tree: &'a Tree, node: &Node) -> Vec<&'a Node> {
    fn walk<'a>(nodes: &'a [Node], node: &Node, path: &mut Vec<&'a Node>) -> bool {
        for one in nodes {
            path.push(one);
            if std::ptr::eq(one, node) || walk(&one.children, node, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let mut path = Vec::new();
    walk(&tree.nodes, node, &mut path);
    path
}

fn is_role(node: &Node, roles: &[&str]) -> bool {
    [&node.role, &node.mac_role].iter().any(|role| roles.contains(&name::role_word(role).as_str()))
}

/// Whether typing goes into the node as text: a text field of any kind.
pub fn takes_text(node: &Node) -> bool {
    is_role(node, &["textinput", "textfield", "textarea", "searchinput", "multilinetextinput", "passwordinput"])
}

/// The check an option-click on `node` adds: its checked, expanded or
/// selected state, else that it's disabled, else the text it shows (a text
/// field's value, a number's value, a label), else that it's visible.
pub fn check(tree: &Tree, node: &Node) -> String {
    let selector = name::name(tree, node).selector;
    for (word, state) in
        [("checked", NodeState::Checked), ("expanded", NodeState::Expanded), ("selected", NodeState::Selected)]
    {
        if let Some(on) = node.state(state) {
            return format!("expect {selector} is {}{word}", if on { "" } else { "not " });
        }
    }
    if !node.enabled {
        return format!("expect {selector} is disabled");
    }
    let value = node.value.as_deref().map(str::trim).filter(|value| !value.is_empty());
    if takes_text(node) {
        return match value {
            Some(value) => format!("expect {selector} shows {}", quote(value)),
            None => format!("expect {selector} is empty"),
        };
    }
    if let Some(value) = value {
        return match value.parse::<f64>() {
            Ok(number) if number.is_finite() => format!("expect number({selector}) == {value}"),
            _ => format!("expect {selector} shows {}", quote(value)),
        };
    }
    match node.label.as_deref().map(str::trim).filter(|label| !label.is_empty()) {
        Some(label) => format!("expect {selector} shows {}", quote(label)),
        None => format!("expect {selector} is visible"),
    }
}

/// A key on its own that's only a modifier, which a recording leaves out:
/// it's in the keys it goes with.
pub fn is_modifier_key(key: &str) -> bool {
    matches!(key, "shift" | "control" | "alt" | "platform" | "function" | "capslock" | "fn" | "cmd" | "ctrl")
}

/// How far a scroll went, the way a `scroll` line says it: points with
/// positive `dy` down the page, or wheel ticks with positive down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Delta {
    Points { dx: f32, dy: f32 },
    Ticks(f32),
}

impl Delta {
    /// A wheel event's delta as GPUI has it, which moves the content: down
    /// the page is negative. Sideways lines become points.
    pub fn from_wheel(lines: bool, x: f32, y: f32) -> Delta {
        if !lines {
            Delta::Points { dx: -x, dy: -y }
        } else if y != 0. {
            Delta::Ticks(-y)
        } else {
            Delta::Points { dx: -x * LINE, dy: 0. }
        }
    }

    fn add(self, other: Delta) -> Option<Delta> {
        match (self, other) {
            (Delta::Points { dx, dy }, Delta::Points { dx: x, dy: y }) => {
                Some(Delta::Points { dx: dx + x, dy: dy + y })
            }
            (Delta::Ticks(a), Delta::Ticks(b)) => Some(Delta::Ticks(a + b)),
            _ => None,
        }
    }
}

/// The button held, from its press.
#[derive(Clone, Debug)]
struct Held {
    spot: Spot,
    button: Button,
    count: usize,
    modifiers: Modifiers,
    moved: bool,
}

/// The last line, which the next event can still add to: a click a double
/// click makes a double click of, a run of typing or keys, a scroll.
#[derive(Clone, Debug, PartialEq)]
enum Pending {
    Click {
        place: String,
        button: Button,
        count: usize,
        modifiers: Option<String>,
    },
    Typing(String),
    Keys(Vec<String>),
    Scroll {
        place: String,
        area: Option<Frame>,
        at: (f32, f32),
        delta: Delta,
    },
    /// A touch: its line, and the node when it's a plain tap on one, which
    /// typing into that node then stands for.
    Tap {
        line: String,
        node: Option<String>,
    },
    /// Text added at the end of a field.
    Typed {
        field: String,
        text: String,
    },
    /// A field's text changed another way: all of it.
    Set {
        field: String,
        value: String,
    },
}

impl Pending {
    fn line(&self) -> Option<String> {
        match self {
            Pending::Click { place, button, count, modifiers } => {
                let click = match (button, count) {
                    (Button::Right, _) => "right click",
                    (Button::Middle, _) => "middle click",
                    (Button::Left, 0 | 1) => "click",
                    (Button::Left, 2) => "double click",
                    (Button::Left, _) => "triple click",
                };
                Some(format!("{click} {place}{}", with(modifiers)))
            }
            Pending::Typing(text) if text.is_empty() => None,
            Pending::Typing(text) => Some(format!("type {}", quote(text))),
            Pending::Tap { line, .. } => Some(line.clone()),
            Pending::Typed { text, .. } if text.is_empty() => None,
            Pending::Typed { field, text } => Some(format!("type {} into {field}", quote(text))),
            Pending::Set { field, value } => Some(format!("set {field} to {}", quote(value))),
            Pending::Keys(keys) => Some(format!("press {}", keys.join(" "))),
            Pending::Scroll { place, delta, .. } => match *delta {
                Delta::Points { dx, dy } if number(dx) == "0" && number(dy) == "0" => None,
                Delta::Points { dx, dy } => Some(format!("scroll {place} by {}, {}", number(dx), number(dy))),
                Delta::Ticks(ticks) if number(ticks) == "0" => None,
                Delta::Ticks(ticks) if ticks > 0. => Some(format!("scroll {place} down {}", number(ticks))),
                Delta::Ticks(ticks) => Some(format!("scroll {place} up {}", number(-ticks))),
            },
        }
    }
}

fn with(modifiers: &Option<String>) -> String {
    modifiers.as_ref().map(|keys| format!(" with {keys}")).unwrap_or_default()
}

/// The modifiers as a line says them, `cmd-shift`, or None.
pub fn modifier_keys(modifiers: Modifiers) -> Option<String> {
    let keys: Vec<&str> = [
        (modifiers.control, "ctrl"),
        (modifiers.alt, "alt"),
        (modifiers.shift, "shift"),
        (modifiers.platform, "cmd"),
        (modifiers.function, "fn"),
    ]
    .into_iter()
    .filter_map(|(on, key)| on.then_some(key))
    .collect();
    (!keys.is_empty()).then(|| keys.join("-"))
}

/// A number as a line says it: whole, or to a tenth.
fn number(value: f32) -> String {
    let tenths = (value * 10.).round() / 10.;
    if tenths == 0. {
        "0".into()
    } else if tenths.fract() == 0. {
        format!("{}", tenths as i64)
    } else {
        format!("{tenths}")
    }
}

/// The lines a recording has so far.
#[derive(Debug, Default)]
pub struct Recorder {
    lines: Vec<String>,
    pending: Option<Pending>,
    held: Option<Held>,
}

impl Recorder {
    /// Every line so far, the one still open last.
    pub fn lines(&self) -> Vec<String> {
        let mut lines = self.lines.clone();
        lines.extend(self.pending.as_ref().and_then(Pending::line));
        lines
    }

    /// The lines no later event can change.
    pub fn done(&self) -> &[String] {
        &self.lines
    }

    /// Whether the open line is a run of typing, which the next character
    /// goes on with.
    pub fn typing(&self) -> bool {
        matches!(self.pending, Some(Pending::Typing(_)))
    }

    /// Closes the open line, at the end.
    pub fn finish(&mut self) {
        self.commit();
    }

    fn commit(&mut self) {
        if let Some(line) = self.pending.take().and_then(|pending| pending.line()) {
            self.lines.push(line);
        }
    }

    /// The first line waits for what the first step acts on to show, or for
    /// the app to settle when it's a key or a point.
    fn begin(&mut self, node: Option<&str>) {
        if self.lines.is_empty() && self.pending.is_none() {
            self.lines.push(match node {
                Some(selector) => format!("wait for {selector}"),
                None => "wait for idle".into(),
            });
        }
    }

    /// A button went down.
    pub fn down(&mut self, spot: Spot, button: Button, count: usize, modifiers: Modifiers) {
        self.held = Some(Held { spot, button, count, modifiers, moved: false });
    }

    /// The press went nowhere: the OS took the touch back.
    pub fn cancel(&mut self) {
        self.held = None;
    }

    /// The pointer moved with a button held.
    pub fn dragged(&mut self, at: (f32, f32)) {
        if let Some(held) = &mut self.held {
            held.moved |= distance(held.spot.at, at) > DRAG_AFTER;
        }
    }

    /// The button came up at `spot`: a click, or a drag when it moved.
    pub fn up(&mut self, spot: Spot) {
        let Some(held) = self.held.take() else {
            return;
        };
        self.begin(held.spot.node.as_ref().map(|node| node.selector.as_str()));
        let moved = held.moved || distance(held.spot.at, spot.at) > DRAG_AFTER;
        let modifiers = modifier_keys(held.modifiers);
        if moved && held.button == Button::Left {
            self.commit();
            self.lines.push(format!("{}{}", drag(&held.spot, &spot), with(&modifiers)));
            return;
        }
        let place = held.spot.place();
        if let Some(Pending::Click { place: last, button, count, modifiers: keys }) = &mut self.pending
            && held.count >= 2
            && *last == place
            && *button == held.button
            && *count + 1 == held.count
            && *keys == modifiers
        {
            *count = held.count;
            return;
        }
        self.commit();
        self.pending = Some(Pending::Click { place, button: held.button, count: held.count.max(1), modifiers });
    }

    /// Whether a scroll at `at` goes on with the open scroll line, which it
    /// then adds to. When it doesn't, the caller names what it's over and
    /// calls [`Recorder::scroll`].
    pub fn scroll_more(&mut self, at: (f32, f32), delta: Delta) -> bool {
        let Some(Pending::Scroll { area, at: start, delta: sum, .. }) = &mut self.pending else {
            return false;
        };
        let over = match area {
            Some(area) => area.contains(at),
            None => distance(*start, at) <= DRAG_AFTER,
        };
        match sum.add(delta) {
            Some(added) if over => {
                *sum = added;
                true
            }
            _ => false,
        }
    }

    /// A scroll that starts a line, over what [`Spot::of_scroll`] found.
    pub fn scroll(&mut self, spot: Spot, delta: Delta) {
        self.begin(spot.node.as_ref().map(|node| node.selector.as_str()));
        self.commit();
        let area = spot.node.as_ref().map(|node| node.frame);
        self.pending = Some(Pending::Scroll { place: spot.place(), area, at: spot.at, delta });
    }

    /// A key, as GPUI writes it (`cmd-k`), and the character it types when
    /// it types into a text field. Runs of typing make one `type` line, and
    /// a backspace takes back what it typed; runs of other keys one `press`
    /// line.
    pub fn key(&mut self, key: &str, typed: Option<char>) {
        self.begin(None);
        match (typed, &mut self.pending) {
            (Some(character), Some(Pending::Typing(text))) => text.push(character),
            (Some(character), _) => {
                self.commit();
                self.pending = Some(Pending::Typing(character.to_string()));
            }
            (None, Some(Pending::Typing(text))) if key == "backspace" && !text.is_empty() => {
                text.pop();
            }
            (None, Some(Pending::Keys(keys))) => keys.push(key.to_owned()),
            (None, _) => {
                self.commit();
                self.pending = Some(Pending::Keys(vec![key.to_owned()]));
            }
        }
    }

    /// A finger came up at `spot`, `held` after it went down ([`Recorder::down`]
    /// with the left button): a drag when it moved, else a long press or a
    /// tap. A tap or long press on a node that has that action plays it
    /// (`tap #add`); anywhere else it plays as a finger (`tap #card at 10%,
    /// 10% like a finger`).
    pub fn lift(&mut self, spot: Spot, held: Duration) {
        let Some(down) = self.held.take() else {
            return;
        };
        self.begin(down.spot.node.as_ref().map(|node| node.selector.as_str()));
        self.commit();
        if down.moved || distance(down.spot.at, spot.at) > DRAG_AFTER {
            self.lines.push(drag(&down.spot, &spot));
            return;
        }
        let place = down.spot.place();
        let plain = down.spot.node.as_ref().filter(|node| node.selector == place);
        let long = held >= LONG_PRESS_AFTER;
        let line = match plain {
            Some(node) if long && node.long_press => format!("long press {place}"),
            Some(node) if !long && node.press => format!("tap {place}"),
            _ if long => format!("long press {place} like a finger"),
            _ => format!("tap {place} like a finger"),
        };
        let node = plain.filter(|_| !long).map(|node| node.selector.clone());
        self.pending = Some(Pending::Tap { line, node });
    }

    /// The text of the field `field` names went from `before` to `after`,
    /// typed on a phone's keyboard. Text added at its end makes a
    /// `type … into` line, which goes on with the next change there and
    /// stands for the tap that focused the field; any other change sets the
    /// field's whole text.
    pub fn text(&mut self, field: &str, before: &str, after: &str) {
        self.begin(Some(field));
        match &mut self.pending {
            Some(Pending::Typed { field: typing, text }) if typing == field => {
                if let Some(added) = after.strip_prefix(before) {
                    text.push_str(added);
                    return;
                }
                let gone = before.strip_prefix(after).filter(|gone| text.ends_with(gone));
                if let Some(gone) = gone {
                    text.truncate(text.len() - gone.len());
                } else {
                    self.pending = Some(Pending::Set { field: field.into(), value: after.into() });
                }
                return;
            }
            Some(Pending::Set { field: setting, value }) if setting == field => {
                *value = after.into();
                return;
            }
            Some(Pending::Tap { node: Some(node), .. }) if node == field => self.pending = None,
            _ => {}
        }
        self.commit();
        self.pending = Some(match after.strip_prefix(before) {
            Some(added) => Pending::Typed { field: field.into(), text: added.into() },
            None => Pending::Set { field: field.into(), value: after.into() },
        });
    }

    /// A check on the node `selector` names, from [`check`].
    pub fn check(&mut self, selector: &str, line: String) {
        self.begin(Some(selector));
        self.commit();
        self.lines.push(line);
    }
}

/// A drag from where a press went down to where it came up: onto another
/// node, or by how far.
fn drag(from: &Spot, to: &Spot) -> String {
    let onto = match &to.node {
        Some(node) if !related(from, to) => format!("to {}", node.selector),
        _ => {
            let (dx, dy) = (to.at.0 - from.at.0, to.at.1 - from.at.1);
            format!("by {}, {}", number(dx), number(dy))
        }
    };
    format!("drag {} {onto}", from.place())
}

fn distance(a: (f32, f32), b: (f32, f32)) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// Whether the drag stayed on its node or one it's in or holds, so it's a
/// drag by an amount, not onto another node.
fn related(from: &Spot, to: &Spot) -> bool {
    match (&from.node, &to.node) {
        (Some(from_node), Some(to_node)) => {
            from_node.selector == to_node.selector || to_node.frame.contains(from.at) || from_node.frame.contains(to.at)
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_lang::{Action, parse};

    fn frame(x: f32, y: f32, width: f32, height: f32) -> Frame {
        Frame { x, y, width, height }
    }

    fn node(role: &str, id: &str, label: &str, at: Frame) -> Node {
        Node {
            role: role.into(),
            id: (!id.is_empty()).then(|| id.into()),
            label: (!label.is_empty()).then(|| label.into()),
            frame: at,
            enabled: true,
            ..Node::default()
        }
    }

    /// Hello's window, cut down: a button, a field, a slider, a list of
    /// rows, a chip and two bins, a checkbox, and a bare stretch with no node.
    fn hello() -> Tree {
        let mut rows = node("List", "rows", "", frame(20., 200., 300., 100.));
        rows.children = (1..=8)
            .map(|row| {
                let mut one = node(
                    "ListItem",
                    &format!("row-{row}"),
                    &format!("Row {row}"),
                    frame(20., 180. + 20. * row as f32, 300., 20.),
                );
                one.selected = Some(false);
                one
            })
            .collect();
        let mut remember = node("CheckBox", "remember", "Remember me", frame(20., 420., 160., 28.));
        remember.checked = Some(true);
        let mut message = node("TextInput", "message", "Message", frame(20., 60., 300., 30.));
        message.value = Some("hi there".into());
        let mut volume = node("Slider", "volume", "Volume", frame(20., 320., 300., 20.));
        volume.value = Some("30".into());
        let card = node("Label", "card", "Card", frame(400., 20., 200., 100.));
        let mut window = node("Window", "", "Hello", frame(0., 0., 720., 480.));
        window.children = vec![
            node("Button", "clicker", "Clicked 1 times", frame(20., 20., 120., 30.)),
            message,
            volume,
            rows,
            node("Button", "chip", "Chip", frame(20., 360., 40., 28.)),
            node("Group", "bin-a", "Bin A: empty", frame(70., 360., 100., 28.)),
            node("Group", "bin-b", "Bin B: chip", frame(180., 360., 100., 28.)),
            remember,
            card,
        ];
        Tree { nodes: vec![window] }
    }

    /// Each line, checked to read as a step of a test.
    fn parses(lines: &[String]) {
        let text = format!("test \"t\" {{\n{}\n}}\n", lines.join("\n"));
        let file = parse(&text).unwrap_or_else(|errors| panic!("{}\n{text}", errors[0].pointed()));
        assert_eq!(file.tests[0].lines.len(), lines.len(), "{text}");
        for line in &file.tests[0].lines {
            assert!(matches!(line.action, Action::Step(_)), "{line:?}");
        }
    }

    fn click(recorder: &mut Recorder, tree: &Tree, at: (f32, f32), count: usize) {
        recorder.down(Spot::of(tree, at), Button::Left, count, Modifiers::default());
        recorder.up(Spot::of(tree, at));
    }

    #[test]
    fn clicks_typing_keys_scrolls_and_drags_become_lines_that_read() {
        let tree = hello();
        let mut recorder = Recorder::default();
        click(&mut recorder, &tree, (60., 30.), 1);
        click(&mut recorder, &tree, (100., 70.), 1);
        for character in "Hi \"you\"".chars() {
            recorder.key(&character.to_string(), Some(character));
        }
        recorder.key("backspace", None);
        recorder.key("enter", None);
        recorder.key("cmd-k", None);
        recorder.key("escape", None);
        // A row, then j twice, which a list takes as keys.
        click(&mut recorder, &tree, (100., 250.), 1);
        recorder.key("j", None);
        recorder.key("j", None);
        // A scroll over a row goes over the list, in one line however many
        // wheel events it takes.
        assert!(!recorder.scroll_more((100., 230.), Delta::from_wheel(false, 0., -40.)));
        recorder.scroll(Spot::of_scroll(&tree, (100., 230.)), Delta::from_wheel(false, 0., -40.));
        assert!(recorder.scroll_more((100., 240.), Delta::from_wheel(false, 0., -80.)));
        // Ticks don't add to points.
        assert!(!recorder.scroll_more((100., 240.), Delta::from_wheel(true, 0., 2.)));
        recorder.scroll(Spot::of_scroll(&tree, (100., 240.)), Delta::from_wheel(true, 0., 2.));
        // The slider, 30% along; a card off its middle; a bare point.
        click(&mut recorder, &tree, (110., 330.), 1);
        click(&mut recorder, &tree, (420., 30.), 1);
        click(&mut recorder, &tree, (500., 300.), 1);
        // The chip dragged onto bin B, then along itself.
        recorder.down(Spot::of(&tree, (40., 374.)), Button::Left, 1, Modifiers::default());
        recorder.dragged((120., 374.));
        recorder.up(Spot::of(&tree, (230., 374.)));
        recorder.down(Spot::of(&tree, (40., 374.)), Button::Left, 1, Modifiers::default());
        recorder.dragged((48., 374.));
        recorder.up(Spot::of(&tree, (40., 340.)));
        recorder.finish();
        let lines = recorder.lines();
        assert_eq!(
            lines,
            [
                "wait for #clicker",
                "click #clicker",
                "click #message",
                r#"type "Hi \"you""#,
                "press enter cmd-k escape",
                "click #row-3",
                "press j j",
                "scroll #rows by 0, 120",
                "scroll #rows up 2",
                "click #volume at 30%",
                "click #card at 10%, 10%",
                "click at 500, 300",
                "drag #chip to #bin-b",
                "drag #chip by 0, -34",
            ]
        );
        parses(&lines);
    }

    #[test]
    fn a_second_and_third_press_make_a_double_and_triple_click() {
        let tree = hello();
        let mut recorder = Recorder::default();
        click(&mut recorder, &tree, (60., 30.), 1);
        click(&mut recorder, &tree, (60., 30.), 2);
        assert_eq!(recorder.lines().last().unwrap(), "double click #clicker");
        click(&mut recorder, &tree, (60., 30.), 3);
        recorder.down(Spot::of(&tree, (60., 30.)), Button::Right, 1, Modifiers { shift: true, ..Modifiers::default() });
        recorder.up(Spot::of(&tree, (60., 30.)));
        let lines = recorder.lines();
        assert_eq!(lines, ["wait for #clicker", "triple click #clicker", "right click #clicker with shift"]);
        parses(&lines);
    }

    #[test]
    fn the_open_line_shows_before_it_closes() {
        let tree = hello();
        let mut recorder = Recorder::default();
        click(&mut recorder, &tree, (100., 70.), 1);
        recorder.key("a", Some('a'));
        assert_eq!(recorder.done(), ["wait for #message", "click #message"]);
        assert_eq!(recorder.lines().last().unwrap(), r#"type "a""#);
        recorder.key("b", Some('b'));
        assert_eq!(recorder.lines().last().unwrap(), r#"type "ab""#);
        // Typing taken all back leaves no line.
        recorder.key("backspace", None);
        recorder.key("backspace", None);
        assert_eq!(recorder.lines(), ["wait for #message", "click #message"]);
    }

    #[test]
    fn a_key_first_waits_for_the_app_to_settle() {
        let mut recorder = Recorder::default();
        recorder.key("cmd-k", None);
        let lines = recorder.lines();
        assert_eq!(lines, ["wait for idle", "press cmd-k"]);
        parses(&lines);
    }

    #[test]
    fn an_option_click_checks_the_state_or_text_the_node_shows() {
        let tree = hello();
        let find = |id: &str| tree.all().into_iter().find(|node| node.id.as_deref() == Some(id)).unwrap();
        let mut recorder = Recorder::default();
        for id in ["clicker", "remember", "message", "volume", "row-2", "rows"] {
            recorder.check(&name::name(&tree, find(id)).selector, check(&tree, find(id)));
        }
        let mut off = find("clicker").clone();
        off.enabled = false;
        let mut empty = find("message").clone();
        empty.value = None;
        let off_tree = Tree { nodes: vec![off.clone()] };
        let empty_tree = Tree { nodes: vec![empty.clone()] };
        let lines =
            [recorder.lines(), vec![check(&off_tree, &off_tree.nodes[0]), check(&empty_tree, &empty_tree.nodes[0])]]
                .concat();
        assert_eq!(
            lines,
            [
                "wait for #clicker",
                r#"expect #clicker shows "Clicked 1 times""#,
                "expect #remember is checked",
                r#"expect #message shows "hi there""#,
                "expect number(#volume) == 30",
                "expect #row-2 is not selected",
                "expect #rows is visible",
                "expect #clicker is disabled",
                "expect #message is empty",
            ]
        );
        parses(&lines);
    }

    #[test]
    fn a_scroll_over_a_point_or_by_lines_sideways_reads() {
        let tree = hello();
        let mut recorder = Recorder::default();
        recorder.scroll(Spot::of_scroll(&tree, (500., 300.)), Delta::from_wheel(true, 1., 0.));
        assert!(recorder.scroll_more((501., 300.), Delta::from_wheel(true, 1., 0.)));
        // Off the point it started at, it's a new line.
        assert!(!recorder.scroll_more((560., 300.), Delta::from_wheel(true, 1., 0.)));
        let lines = recorder.lines();
        assert_eq!(lines, ["wait for idle", "scroll at 500, 300 by -40, 0"]);
        parses(&lines);
    }

    fn touch(recorder: &mut Recorder, tree: &Tree, at: (f32, f32), to: (f32, f32), ms: u64) {
        recorder.down(Spot::of(tree, at), Button::Left, 1, Modifiers::default());
        recorder.dragged(to);
        recorder.lift(Spot::of(tree, to), Duration::from_millis(ms));
    }

    /// Hello as a phone app has it: the button, chip and field with the
    /// actions Flutter gives them.
    fn phone() -> Tree {
        let mut tree = hello();
        for node in &mut tree.nodes[0].children {
            match node.id.as_deref() {
                Some("clicker") | Some("message") => node.actions = vec!["press".into(), "focus".into()],
                Some("chip") => node.actions = vec!["press".into(), "long_press".into()],
                _ => {}
            }
        }
        tree
    }

    #[test]
    fn touches_are_taps_long_presses_and_drags() {
        let tree = phone();
        let mut recorder = Recorder::default();
        touch(&mut recorder, &tree, (60., 30.), (61., 31.), 90);
        // No press action, off its middle, or no node: a finger plays it.
        touch(&mut recorder, &tree, (420., 30.), (420., 30.), 90);
        touch(&mut recorder, &tree, (500., 300.), (500., 300.), 90);
        touch(&mut recorder, &tree, (40., 374.), (40., 374.), 700);
        touch(&mut recorder, &tree, (500., 70.), (500., 70.), 700);
        touch(&mut recorder, &tree, (170., 250.), (170., 150.), 300);
        touch(&mut recorder, &tree, (40., 374.), (230., 374.), 300);
        recorder.finish();
        let lines = recorder.lines();
        assert_eq!(
            lines,
            [
                "wait for #clicker",
                "tap #clicker",
                "tap #card at 10%, 10% like a finger",
                "tap at 500, 300 like a finger",
                "long press #chip",
                "long press #card like a finger",
                "drag #row-3 by 0, -100",
                "drag #chip to #bin-b",
            ]
        );
        parses(&lines);
    }

    #[test]
    fn typing_on_a_phone_types_into_the_field_it_tapped() {
        let tree = phone();
        let mut recorder = Recorder::default();
        touch(&mut recorder, &tree, (100., 75.), (100., 75.), 80);
        assert_eq!(recorder.lines().last().unwrap(), "tap #message");
        recorder.text("#message", "hi there", "hi there A");
        recorder.text("#message", "hi there A", "hi there Ada");
        recorder.text("#message", "hi there Ada", "hi there Ad");
        assert_eq!(recorder.lines(), ["wait for #message", r#"type " Ad" into #message"#]);
        // A change before the end sets the whole text in its place, and goes
        // on doing so.
        recorder.text("#message", "hi there Ad", "hi Ad");
        recorder.text("#message", "hi Ad", "hi Ada");
        assert_eq!(recorder.lines().last().unwrap(), r#"set #message to "hi Ada""#);
        // Text typed and taken back leaves no line.
        touch(&mut recorder, &tree, (60., 30.), (60., 30.), 80);
        recorder.text("#message", "", "x");
        recorder.text("#message", "x", "");
        recorder.text("#volume", "30", "");
        recorder.finish();
        let lines = recorder.lines();
        assert_eq!(
            lines,
            ["wait for #message", r#"set #message to "hi Ada""#, "tap #clicker", r#"set #volume to """#,]
        );
        parses(&lines);
    }

    #[test]
    fn numbers_are_whole_or_to_a_tenth() {
        assert_eq!(number(12.04), "12");
        assert_eq!(number(-0.04), "0");
        assert_eq!(number(2.46), "2.5");
        assert_eq!(number(-3.), "-3");
    }

    #[test]
    fn modifiers_read_in_one_order() {
        let all = Modifiers { control: true, alt: true, shift: true, platform: true, function: true };
        assert_eq!(modifier_keys(all).unwrap(), "ctrl-alt-shift-cmd-fn");
        assert_eq!(modifier_keys(Modifiers::default()), None);
        assert!(is_modifier_key("shift") && !is_modifier_key("k"));
    }
}
