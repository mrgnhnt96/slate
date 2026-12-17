//! `slate pick --to NAME` and `slate record FILE --to NAME`: pick and
//! record in an app slate reaches over a connection, such as a Flutter app
//! on a simulator. The app draws the overlay and hands over each touch with
//! the tree it landed on (`docs/protocol.md#overlay`); slate names the
//! nodes and writes the lines, the way it does for a GPUI app, and sends
//! back what the overlay shows.

use std::io::BufRead;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use slate::name;
use slate::recorder::{self, Recorder, Spot};
use slate::steps::{Button, Modifiers};
use slate::tree::{Node, Tree};

use crate::client::{Client, Failure};

/// The id of the overlay's own node: it and what's in it are left out of
/// the trees slate names nodes in.
pub const OVERLAY_ID: &str = "slate-pick-overlay";
/// How often slate reads the overlay.
const TICK: Duration = Duration::from_millis(50);
/// How long the app may not answer before slate stops.
const GONE_AFTER: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    Pick,
    Record,
}

impl Mode {
    fn word(self) -> &'static str {
        match self {
            Mode::Pick => "pick",
            Mode::Record => "record",
        }
    }
}

/// Something the overlay saw, from `GET /overlay`.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Event {
    /// A finger went down on the app, with the tree it touched.
    Down(Touch),
    Move(Touch),
    /// A finger came up, with the tree from before the app answered it.
    Up(Touch),
    Cancel {
        pointer: i64,
    },
    /// A touch made after the overlay's Check, with the tree it touched:
    /// the app didn't get it.
    Check(Touch),
    /// The focused text field's text changed, typed on the keyboard.
    Text {
        #[serde(rename = "ref")]
        node: u64,
        before: String,
        value: String,
        nodes: Vec<Node>,
    },
    /// The overlay's Done was pressed.
    Done,
}

#[derive(Debug, Deserialize)]
pub struct Touch {
    pub pointer: i64,
    pub x: f32,
    pub y: f32,
    /// When, in milliseconds, from a clock of the app's own.
    #[serde(default)]
    pub ms: u64,
    /// Whether the app got the touch: in a recording unless it's a check,
    /// in a pick only with Use app on.
    #[serde(default)]
    pub app: bool,
    #[serde(default)]
    pub nodes: Option<Vec<Node>>,
}

/// The finger slate follows: the first down, until it comes up.
struct Finger {
    pointer: i64,
    ms: u64,
    app: bool,
    tree: Tree,
}

/// A pick or a recording, fed the overlay's events.
pub struct Session {
    mode: Mode,
    recorder: Recorder,
    finger: Option<Finger>,
    /// What the overlay should show (`POST /overlay`'s `show`).
    pub show: Value,
    /// Whether Done was pressed.
    pub done: bool,
}

impl Session {
    pub fn new(mode: Mode) -> Self {
        let hint = match mode {
            Mode::Pick => "Touch a control to see its selector; lift to copy it",
            Mode::Record => "Use the app: each touch and each run of typing is a line",
        };
        Session { mode, recorder: Recorder::default(), finger: None, show: json!({ "hint": hint }), done: false }
    }

    /// The recording so far, its open line last.
    pub fn lines(&self) -> Vec<String> {
        self.recorder.lines()
    }

    /// Ends the recording: its open line closes.
    pub fn finish(&mut self) {
        self.recorder.finish();
    }

    /// Takes one event, and gives the selector a pick copies.
    pub fn feed(&mut self, event: Event) -> Option<String> {
        match (self.mode, event) {
            (_, Event::Done) => self.done = true,
            (mode, Event::Down(touch)) => {
                if self.finger.is_some() {
                    return None;
                }
                let tree = tree_of(touch.nodes.unwrap_or_default());
                let at = (touch.x, touch.y);
                if mode == Mode::Record {
                    self.recorder.down(Spot::of(&tree, at), Button::Left, 1, Modifiers::default());
                }
                self.show_at(&tree, at, None);
                self.finger = Some(Finger { pointer: touch.pointer, ms: touch.ms, app: touch.app, tree });
            }
            (mode, Event::Move(touch)) => {
                let finger = self.finger.as_ref().filter(|finger| finger.pointer == touch.pointer)?;
                let at = (touch.x, touch.y);
                if mode == Mode::Record {
                    self.recorder.dragged(at);
                } else if !finger.app {
                    let tree = finger.tree.clone();
                    self.show_at(&tree, at, None);
                }
            }
            (mode, Event::Up(touch)) => {
                let finger = self.finger.take_if(|finger| finger.pointer == touch.pointer)?;
                let tree = touch.nodes.map(tree_of).unwrap_or(finger.tree);
                let at = (touch.x, touch.y);
                if mode == Mode::Record {
                    let held = Duration::from_millis(touch.ms.saturating_sub(finger.ms));
                    self.recorder.lift(Spot::of(&tree, at), held);
                    self.show_at(&tree, at, None);
                    return None;
                }
                if finger.app {
                    self.show = json!({ "hint": "Using the app: turn Use app off to pick" });
                    return None;
                }
                let selector = tree.hit(at).map(|node| name::name(&tree, node).selector);
                self.show_at(&tree, at, selector.as_ref().map(|selector| format!("Copied {selector}")));
                return selector;
            }
            (_, Event::Cancel { pointer }) => {
                if self.finger.take_if(|finger| finger.pointer == pointer).is_some() {
                    self.recorder.cancel();
                }
            }
            (Mode::Record, Event::Check(touch)) => {
                let tree = tree_of(touch.nodes.unwrap_or_default());
                let at = (touch.x, touch.y);
                if let Some(node) = tree.hit(at) {
                    self.recorder.check(&name::name(&tree, node).selector, recorder::check(&tree, node));
                }
                self.show_at(&tree, at, None);
            }
            (Mode::Record, Event::Text { node, before, value, nodes }) => {
                let tree = tree_of(nodes);
                if let Some(field) = tree.all().into_iter().find(|one| one.node_ref == Some(node)) {
                    self.recorder.text(&name::name(&tree, field).selector, &before, &value);
                    self.show = shown(&tree, field, self.last_line());
                }
            }
            (Mode::Pick, Event::Check(_) | Event::Text { .. }) => {}
        }
        None
    }

    /// Shows the node at `at`, with `hint` under it (in a recording, the
    /// line last written).
    fn show_at(&mut self, tree: &Tree, at: (f32, f32), hint: Option<String>) {
        let hint = match self.mode {
            Mode::Record => self.last_line(),
            Mode::Pick => hint.unwrap_or_else(|| "Lift to copy the selector".into()),
        };
        self.show = match tree.hit(at) {
            Some(node) => shown(tree, node, hint),
            None if self.mode == Mode::Pick => json!({ "hint": "No control here: touch another" }),
            None => json!({ "hint": hint }),
        };
    }

    fn last_line(&self) -> String {
        match self.recorder.lines().last() {
            Some(line) => format!("Recorded: {line}"),
            None => "Recording: nothing yet".into(),
        }
    }
}

/// What the overlay shows about `node`.
fn shown(tree: &Tree, node: &Node, hint: String) -> Value {
    let named = name::name(tree, node);
    json!({
        "frame": node.frame,
        "selector": named.selector,
        "about": name::about(node, &named),
        "states": name::states(node),
        "hint": hint,
    })
}

/// The app's tree from an event's nodes, without the overlay, marked the
/// way a drive marks what it reads.
pub fn tree_of(mut nodes: Vec<Node>) -> Tree {
    fn strip(nodes: &mut Vec<Node>) {
        nodes.retain(|node| node.id.as_deref() != Some(OVERLAY_ID));
        for node in nodes {
            strip(&mut node.children);
        }
    }
    strip(&mut nodes);
    let mut tree = Tree { nodes };
    tree.mark_clipped();
    tree.mark_covered();
    tree
}

/// The events in a `GET /overlay` answer, those of a kind slate doesn't
/// know left out.
fn events(answer: &mut Value) -> Vec<Event> {
    let Some(Value::Array(events)) = answer.get_mut("events").map(Value::take) else {
        return Vec::new();
    };
    events.into_iter().filter_map(|event| serde_json::from_value(event).ok()).collect()
}

/// Turns the overlay on in the app `client` reaches and feeds `on_event`'s
/// session each event until Done is pressed, Enter is pressed here, or the
/// app stops answering; `tick` runs after each read. The overlay is off
/// again when it returns.
pub fn watch(
    client: &Client,
    mode: Mode,
    mut picked: impl FnMut(&str),
    mut tick: impl FnMut(&Session) -> Result<(), String>,
) -> Result<Session, String> {
    let info = client.info().map_err(|failure| format!("the app didn't answer: {failure}"))?;
    if !info.overlay {
        return Err(format!(
            "{} has no overlay to {} with: update its slate_flutter to one that serves /overlay, or for a GPUI app \
             launch it with slate {} -- <app>",
            info.describe(),
            mode.word(),
            mode.word()
        ));
    }
    let mut session = Session::new(mode);
    let turn_on = || client.set_overlay(&json!({ "mode": mode.word(), "show": session_hint(mode) }));
    turn_on().map_err(|failure| format!("couldn't turn the overlay on: {failure}"))?;
    let enter = Arc::new(AtomicBool::new(false));
    {
        let enter = enter.clone();
        std::thread::spawn(move || {
            // EOF isn't Enter: a run with no terminal stops on Done alone.
            if std::io::stdin().lock().lines().next().is_some_and(|line| line.is_ok()) {
                enter.store(true, Ordering::Relaxed);
            }
        });
    }
    let mut sent = session.show.clone();
    let mut answered = Instant::now();
    let outcome = loop {
        std::thread::sleep(TICK);
        if enter.load(Ordering::Relaxed) {
            break Ok(());
        }
        let mut answer = match client.overlay() {
            Ok(answer) => answer,
            Err(Failure::Unreachable(problem)) if answered.elapsed() >= GONE_AFTER => {
                eprintln!("slate: the app stopped answering: {problem}");
                break Ok(());
            }
            Err(Failure::Unreachable(_)) => continue,
            Err(failure) => break Err(format!("reading the overlay: {failure}")),
        };
        answered = Instant::now();
        if answer["mode"] == "off" {
            // The app turned it off: it went a while unread, or restarted.
            if let Err(failure) = turn_on() {
                break Err(format!("couldn't turn the overlay on again: {failure}"));
            }
            sent = Value::Null;
        }
        for event in events(&mut answer) {
            if let Some(selector) = session.feed(event) {
                picked(&selector);
            }
        }
        if session.show != sent {
            match client.set_overlay(&json!({ "show": session.show })) {
                Ok(_) => sent = session.show.clone(),
                Err(failure) => eprintln!("slate: couldn't update the overlay: {failure}"),
            }
        }
        if let Err(problem) = tick(&session) {
            break Err(problem);
        }
        if session.done {
            break Ok(());
        }
    };
    let _ = client.set_overlay(&json!({ "mode": "off" }));
    session.finish();
    outcome.map(|()| session)
}

fn session_hint(mode: Mode) -> Value {
    Session::new(mode).show
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(value: Value) -> Event {
        serde_json::from_value(value).unwrap()
    }

    /// An app's tree as a Flutter app sends it: a counter button and a name
    /// field, under the overlay's own nodes.
    fn nodes(count: u32, name: &str) -> Value {
        json!([{
            "ref": 0, "role": "GenericContainer", "frame": {"x": 0, "y": 0, "width": 400, "height": 800},
            "enabled": true, "focused": false,
            "children": [
                {"ref": 1, "role": "Button", "id": "add", "label": format!("Add ({count})"),
                 "frame": {"x": 20, "y": 100, "width": 200, "height": 48}, "enabled": true, "focused": false, "actions": ["press", "focus"]},
                {"ref": 2, "role": "TextInput", "id": "name", "label": "Name", "value": name,
                 "frame": {"x": 20, "y": 200, "width": 300, "height": 48}, "enabled": true, "focused": false,
                 "actions": ["press", "focus", "set_text"]},
                {"ref": 3, "role": "GenericContainer", "id": OVERLAY_ID,
                 "frame": {"x": 0, "y": 0, "width": 400, "height": 800}, "enabled": true, "focused": false,
                 "children": [{"ref": 4, "role": "Label", "id": "slate-pick-selector", "label": "#add",
                               "frame": {"x": 10, "y": 700, "width": 380, "height": 20}, "enabled": true, "focused": false}]},
            ],
        }])
    }

    fn touch(kind: &str, x: f32, y: f32, ms: u64, app: bool, count: u32) -> Event {
        event(json!({"kind": kind, "pointer": 1, "x": x, "y": y, "ms": ms, "app": app, "nodes": nodes(count, "")}))
    }

    #[test]
    fn the_overlay_is_left_out_of_the_tree() {
        let tree = tree_of(serde_json::from_value(nodes(0, "")).unwrap());
        let ids: Vec<_> = tree.all().iter().filter_map(|node| node.id.clone()).collect();
        assert_eq!(ids, ["add", "name"]);
    }

    #[test]
    fn a_pick_shows_the_node_under_the_finger_and_copies_it_when_it_lifts() {
        let mut session = Session::new(Mode::Pick);
        assert_eq!(session.feed(touch("down", 60., 120., 0, false, 0)), None);
        assert_eq!(session.show["selector"], "#add");
        assert_eq!(session.show["about"], "Button \"Add (0)\" \u{b7} unique");
        assert_eq!(session.show["states"], "enabled");
        assert_eq!(session.show["frame"], json!({"x": 20., "y": 100., "width": 200., "height": 48.}));
        session.feed(event(json!({"kind": "move", "pointer": 1, "x": 60., "y": 220.})));
        assert_eq!(session.show["selector"], "#name");
        assert_eq!(session.feed(touch("up", 60., 220., 90, false, 0)).as_deref(), Some("#name"));
        assert_eq!(session.show["hint"], "Copied #name");
        // Nothing there, or the app's own touch: nothing copied.
        session.feed(touch("down", 380., 700., 0, false, 0));
        assert_eq!(session.feed(touch("up", 380., 700., 50, false, 0)), None);
        session.feed(touch("down", 60., 120., 0, true, 0));
        assert_eq!(session.feed(touch("up", 60., 120., 50, true, 0)), None);
        session.feed(event(json!({"kind": "done"})));
        assert!(session.done);
    }

    #[test]
    fn a_recording_writes_taps_typing_and_checks() {
        let mut session = Session::new(Mode::Record);
        session.feed(touch("down", 60., 120., 1000, true, 0));
        session.feed(touch("up", 61., 121., 1080, true, 0));
        assert_eq!(session.show["hint"], "Recorded: tap #add");
        session.feed(touch("down", 60., 220., 2000, true, 1));
        session.feed(touch("up", 60., 220., 2060, true, 1));
        for (before, value) in [("", "A"), ("A", "Ada")] {
            session.feed(event(
                json!({"kind": "text", "ref": 2, "before": before, "value": value, "nodes": nodes(1, value)}),
            ));
        }
        session.feed(touch("down", 60., 120., 3000, true, 1));
        session.feed(event(json!({"kind": "cancel", "pointer": 1})));
        session.feed(touch("check", 60., 120., 4000, false, 1));
        session.feed(touch("down", 60., 120., 5000, true, 1));
        session.feed(touch("up", 60., 120., 5900, true, 1));
        session.finish();
        assert_eq!(
            session.lines(),
            [
                "wait for #add",
                "tap #add",
                r#"type "Ada" into #name"#,
                r#"expect #add shows "Add (1)""#,
                "long press #add like a finger",
            ]
        );
    }

    #[test]
    fn a_second_finger_and_unknown_events_are_left_alone() {
        let mut answer = json!({"mode": "record", "events": [
            {"kind": "down", "pointer": 1, "x": 60, "y": 120, "ms": 0, "app": true, "nodes": nodes(0, "")},
            {"kind": "down", "pointer": 2, "x": 60, "y": 220, "ms": 5, "app": true, "nodes": nodes(0, "")},
            {"kind": "pinch", "scale": 2},
            {"kind": "up", "pointer": 2, "x": 60, "y": 220, "ms": 50, "app": true, "nodes": nodes(0, "")},
            {"kind": "up", "pointer": 1, "x": 60, "y": 120, "ms": 60, "app": true, "nodes": nodes(0, "")},
        ]});
        let events = events(&mut answer);
        assert_eq!(events.len(), 4);
        let mut session = Session::new(Mode::Record);
        for event in events {
            session.feed(event);
        }
        assert_eq!(session.lines(), ["wait for #add", "tap #add"]);
    }
}
