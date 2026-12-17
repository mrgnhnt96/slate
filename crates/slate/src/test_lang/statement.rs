//! The lines of a test, each one or two steps:
//!
//! ```text
//! click #send                       left click in the middle of a node
//! click #volume at 30%              how far along it (a slider); at 25%, 50% for x and y
//! click at 120, 40                  a point in the window
//! click #row with cmd-shift         modifier keys held
//! double click #pad                 also triple, right and middle click
//! hover #pad, hover at 10, 20       the pointer onto a place
//! unhover #pad                      the pointer out of the window
//! move to 10, 20                    the pointer to a place; with the button held from a
//!                                   press, in 10 moves (over 300ms when it says)
//! long press #pad for 1s            held down (800ms when it doesn't say)
//! tap #clicker                      the node's own press action, without the pointer
//! tap #allow like a finger          a real tap by the OS (a phone): also click, long
//!                                   press, scroll by and drag end with like a finger
//! back, home                        the phone's Back and Home buttons, by the OS
//! tap os "Allow" within 5s          what the phone's OS draws, by its label: a
//!                                   permission prompt's button (10s when it doesn't say)
//! focus #message
//! type "hi"                         typed into what has focus
//! type "hi" into #message           focus, then type
//! press cmd-k                       keys, as the app's keymap reads them: press j j enter
//! press #card with alt              the left button down on a place and held (a place:
//!                                   #id, a label in quotes, at x, y, or an alias), so a
//!                                   shot or an expect can look mid-drag
//! release                           the held button let go, where the pointer is
//! clear #message
//! set #volume to 40                 a value: a number, or "text"
//! choose menuitem "Pear" from #fruit within 2s
//! scroll #rows down 2               wheel ticks; up 2
//! scroll #rows by 0, 120            points
//! scroll #rows to top               an edge: top, bottom, left, right
//! scroll until #row-20 within 5s    a page at a time until the node shows
//! drag #chip to #bin over 200ms     also drag #chip by 40, 0; with alt
//! drop "a.md", "b.txt" on #files    files dropped from outside
//! menu "View > Hide Sidebar"
//! resize 800x500
//! wait 300ms
//! wait for <check> within 3s        until it holds (10s when it doesn't say)
//! wait for idle within 3s           until nothing is left to draw, animate or
//!                                   load (10s when it doesn't say)
//! wait for window "Accounts"        until a window with that title is open; with
//!                                   to close, until it's closed (10s, or within)
//! close window                      the window an in window block is in, or the
//! close window "Accounts"           one with that title
//! expect <check>                    it holds now
//! assume <condition>                a script's value holds: the run stops as an error if not
//! log value                         a value into the report
//! save users to "users.json"        a value into a file of the run's folder
//! shot "name", tree "name", menus "name"
//! compare "name" of #card tolerance 8 allow 0.5% mask #clock
//! record "name" as gif, stop record "name"
//! ```

use serde_json::Value;

use crate::steps::{
    self, At, Button, Choose, Click, Compare, Drag, Edge, FileDrop, LongPress, MoveTo, NodeValue, OsTap, Place, Point,
    PressAt, Release, Scroll, SetValue, Step, Until,
};

use super::condition::check;
use super::cursor::Cursor;
use super::values::{self, Eval, Names, Statement};
use super::{Action, Ask, Error, Guard, Line, Video};

/// Reads a line of a test: its actions, each checked as a steps file's
/// step is. `names` are the variables the lines before it `let`.
pub(super) fn statement(cursor: &mut Cursor, names: &mut Names) -> Result<Vec<Action>, Error> {
    let start = cursor.here();
    let actions = actions(cursor, names)?;
    cursor.end()?;
    for action in &actions {
        if let Action::Step(step) = action {
            check_step(step).map_err(|problem| cursor.error_at(start, problem))?;
        }
    }
    Ok(actions)
}

fn actions(cursor: &mut Cursor, names: &mut Names) -> Result<Vec<Action>, Error> {
    let at = cursor.here();
    let word = cursor.word("a step, like click #send")?;
    let step = |step| Ok(vec![Action::Step(step)]);
    let eval = |cursor: &Cursor, statement| Action::Value(Eval { statement, code: cursor.code().to_owned() });
    match word {
        "let" => Ok(vec![Action::Value(values::let_line(cursor, names)?)]),
        "log" => {
            let value = values::value(cursor, names)?;
            Ok(vec![eval(cursor, Statement::Log(value))])
        }
        "save" => {
            let value = values::value(cursor, names)?;
            cursor.expect("to")?;
            let at = cursor.here();
            let name = cursor.string("a file name in quotes, like save users to \"users.json\"")?;
            values::check_save_name(&name).map_err(|problem| cursor.error_at(at, problem))?;
            Ok(vec![eval(cursor, Statement::Save { value, name })])
        }
        "click" => step(click(cursor, Button::Left, 1)?),
        "double" | "triple" | "right" | "middle" => {
            cursor.expect("click")?;
            step(match word {
                "double" => click(cursor, Button::Left, 2)?,
                "triple" => click(cursor, Button::Left, 3)?,
                "right" => click(cursor, Button::Right, 1)?,
                _ => click(cursor, Button::Middle, 1)?,
            })
        }
        "hover" => step(Step::Hover(place(cursor)?)),
        "unhover" => step(Step::Unhover(cursor.target()?)),
        "move" => {
            cursor.expect("to")?;
            let mut to = MoveTo::to(place(cursor)?);
            if cursor.eat("over") {
                to.duration = Some(cursor.duration("how long the move takes")?);
            }
            step(Step::MoveTo(to))
        }
        "release" => step(Step::Release(Release {})),
        "long" => {
            cursor.expect("press")?;
            let place = place(cursor)?;
            let duration = if cursor.eat("for") { cursor.duration("how long it holds")? } else { steps::LONG_PRESS };
            let os = finger(cursor)?;
            step(Step::LongPress(LongPress { place, duration, os }))
        }
        "tap" => {
            if cursor.peek_word() == Some("os") {
                cursor.expect("os")?;
                let label = cursor.string("the label the OS shows, in quotes, like tap os \"Allow\"")?;
                let timeout = within(cursor)?.unwrap_or(steps::UNTIL_TIMEOUT);
                return step(Step::TapOs(OsTap { label, timeout }));
            }
            let place = place(cursor)?;
            if finger(cursor)? {
                return step(Step::Click(Click { place, ..Click::at(0., 0.) }.by_finger()));
            }
            match place {
                Place::Node { node, at: None } => step(Step::Press(node)),
                _ => Err(cursor.error_at(
                    at,
                    "tap presses a node by its own action; a point, or a place in a node, needs click, or tap … like a finger",
                )),
            }
        }
        "back" => step(Step::Back),
        "home" => step(Step::Home),
        "focus" => step(Step::Focus(cursor.target()?)),
        "type" => {
            // Text in quotes types as a step; any other value is worked out
            // as the test plays.
            let start = cursor.here();
            let typed = match literal_text(cursor) {
                Some(text) => Action::Step(Step::Type(text)),
                None => {
                    cursor.rewind(start);
                    let value = values::value(cursor, names)?;
                    eval(cursor, Statement::Type(value))
                }
            };
            if cursor.eat("into") {
                let node = cursor.target()?;
                return Ok(vec![Action::Step(Step::Focus(node)), typed]);
            }
            Ok(vec![typed])
        }
        "press" if cursor.place_next() => {
            let place = place(cursor)?;
            step(Step::PressAt(PressAt { place, modifiers: modifiers(cursor)? }))
        }
        "press" => {
            let (_, keys) = cursor.remainder();
            if keys.is_empty() {
                return Err(cursor.expected("keys, like press cmd-k or press j j enter"));
            }
            step(Step::Key(keys.to_owned()))
        }
        "clear" => step(Step::Clear(cursor.target()?)),
        "set" => {
            let node = cursor.target()?;
            cursor.expect("to")?;
            let start = cursor.here();
            let value = if cursor.peek_number() {
                cursor.number("a value").ok().map(NodeValue::Number)
            } else {
                cursor.string("a value").ok().map(NodeValue::Text)
            };
            match value {
                Some(value) if cursor.at_end() => step(Step::SetValue(SetValue { node, value })),
                _ => {
                    cursor.rewind(start);
                    let value = values::value(cursor, names)?;
                    Ok(vec![eval(cursor, Statement::Set { node, value })])
                }
            }
        }
        "choose" => {
            let option = cursor.target()?;
            let node = if cursor.eat("from") { Some(cursor.target()?) } else { None };
            let timeout = within(cursor)?.unwrap_or(steps::UNTIL_TIMEOUT);
            step(Step::Choose(Choose { node, option, timeout }))
        }
        "scroll" => {
            let mut scroll = scroll(cursor)?;
            scroll.os = finger(cursor)?;
            step(Step::Scroll(scroll))
        }
        "drag" => step(Step::Drag(drag(cursor)?)),
        "drop" => {
            let mut paths = vec![cursor.string("a file's path in quotes, like drop \"notes.md\" on #files")?];
            while cursor.eat_mark(",") {
                paths.push(cursor.string("another file's path in quotes")?);
            }
            cursor.expect("on")?;
            step(Step::Drop(FileDrop { place: place(cursor)?, paths }))
        }
        "menu" => step(Step::Menu(cursor.string("the menu item's path in quotes, like menu \"View > Hide Sidebar\"")?)),
        "menus" => step(Step::Menus(name(cursor, "menus")?)),
        "shot" => step(Step::Shot(name(cursor, "shot")?)),
        "tree" => step(Step::Tree(name(cursor, "tree")?)),
        "resize" => {
            let (at, size) = cursor.chunk("the window's new size, like resize 800x500")?;
            step(Step::Resize(crate::protocol::Size::parse(size).map_err(|problem| cursor.error_at(at, problem))?))
        }
        "wait" => {
            if cursor.eat("for") {
                // `idle`, unless the test named a value that.
                let at = cursor.here();
                if !names.has("idle") && cursor.eat("idle") {
                    if cursor.at_end() || cursor.peek_word() == Some("within") {
                        let timeout = within(cursor)?.unwrap_or(steps::UNTIL_TIMEOUT);
                        return step(Step::Idle(steps::Idle { timeout }));
                    }
                    cursor.rewind(at);
                }
                // `window "Accounts"`, unless the test named a value that.
                if !names.has("window") && cursor.eat("window") {
                    if cursor.peek_mark("\"") {
                        return step(Step::WaitForWindow(wait_for_window(cursor)?));
                    }
                    cursor.rewind(at);
                }
                let wait = |within: Option<u64>| within.unwrap_or(steps::UNTIL_TIMEOUT);
                return Ok(vec![match checked(cursor, names, true)? {
                    Checked::Node(check, within) => Action::Step(Step::Until(Until {
                        node: check.node,
                        condition: check.condition,
                        timeout: wait(within),
                    })),
                    Checked::Value(cond, within) => {
                        eval(cursor, Statement::Expect { cond, within: Some(wait(within)) })
                    }
                }]);
            }
            step(Step::Wait(cursor.duration("how long to wait, like wait 300ms, or wait for #node")?))
        }
        "expect" => Ok(vec![match checked(cursor, names, false)? {
            Checked::Node(check, _) => Action::Step(Step::Expect(check)),
            Checked::Value(cond, _) => eval(cursor, Statement::Expect { cond, within: None }),
        }]),
        "assume" => Ok(vec![assume(cursor, names)?]),
        "compare" => step(Step::Compare(compare(cursor)?)),
        "check" => {
            cursor.expect("accessibility")?;
            let skip = if cursor.eat("skip") {
                Some(cursor.string("a skip file's path in quotes, like check accessibility skip \"a11y.skip\"")?)
            } else {
                None
            };
            step(Step::Accessibility(steps::Accessibility { skip }))
        }
        "record" => {
            let name = name(cursor, "record")?;
            let format = if cursor.eat("as") {
                match cursor.word("gif or mp4")? {
                    "gif" => Some(Video::Gif),
                    "mp4" => Some(Video::Mp4),
                    other => return Err(cursor.error(format!("a recording is saved as gif or mp4, not {other}"))),
                }
            } else {
                None
            };
            check_record_name(&name).map_err(|problem| cursor.error_at(at, problem))?;
            Ok(vec![Action::Record { name, format }])
        }
        "stop" => {
            cursor.expect("record")?;
            Ok(vec![Action::StopRecord(name(cursor, "stop record")?)])
        }
        "close" => {
            cursor.expect("window")?;
            let window = if cursor.at_end() {
                None
            } else {
                Some(cursor.string("the window's title in quotes, like close window \"Accounts\", or nothing for the one the block is in")?)
            };
            step(Step::CloseWindow(steps::CloseWindow { window }))
        }
        "settle" => match cursor.word("off or on, like settle off")? {
            "off" => Ok(vec![Action::Settle(false)]),
            "on" => Ok(vec![Action::Settle(true)]),
            other => Err(cursor.error(format!("settle is off or on, not {other}"))),
        },
        _ => Err(cursor.error_at(at, format!("`{word}` isn't a step: {}", known()))),
    }
}

/// `assume <condition>`, after `assume`: on values only, and it doesn't
/// wait.
fn assume(cursor: &mut Cursor, names: &Names) -> Result<Action, Error> {
    let start = cursor.here();
    let code = cursor.code().to_owned();
    let cond = match values::condition(cursor, names).and_then(|cond| cursor.end().map(|()| cond)) {
        Ok(cond) => cond,
        Err(error) => {
            // A check on a node is the screen's: say so, not that it isn't a value.
            cursor.rewind(start);
            if check(cursor).is_ok() && cursor.end().is_ok() {
                let rest = code.strip_prefix("assume ").unwrap_or(&code);
                let message = format!("assume checks a script value, and this reads the screen: write expect {rest}");
                return Err(cursor.error_at(start, message));
            }
            return Err(error);
        }
    };
    Ok(Action::Value(Eval { statement: Statement::Assume(cond), code }))
}

/// Text in quotes and nothing after it but `into`.
fn literal_text(cursor: &mut Cursor) -> Option<String> {
    let text = cursor.string("text").ok()?;
    (cursor.at_end() || cursor.peek_word() == Some("into")).then_some(text)
}

/// What `expect`, `wait for` or `if` checks: a node, as a step checks it,
/// or a value the runner works out; and its `within`, when it has one.
enum Checked {
    Node(crate::check::Check, Option<u64>),
    Value(values::Cond, Option<u64>),
}

/// What an `if` or `else if` asks, after the word: a check or a condition,
/// as `expect` takes them, and maybe `within 2s`.
pub(super) fn guard(cursor: &mut Cursor, names: &Names) -> Result<Guard, Error> {
    Ok(match checked(cursor, names, true)? {
        Checked::Node(check, within) => Guard { ask: Ask::Node(check), within },
        Checked::Value(cond, within) => Guard { ask: Ask::Value(cond), within },
    })
}

/// A check on a node when the line reads as one, so it plays as a step
/// anywhere; else a condition on values. A line that only says what a node
/// check says shows its problem as one; when neither reads, the problem
/// shown is the one found furthest along the line. `waits` says whether it
/// may end with `within 3s`.
fn checked(cursor: &mut Cursor, names: &Names, waits: bool) -> Result<Checked, Error> {
    let start = cursor.here();
    let ends = |cursor: &mut Cursor| -> Result<Option<u64>, Error> {
        let timeout = if waits { within(cursor)? } else { None };
        cursor.end()?;
        Ok(timeout)
    };
    // The node check's problem, and whether it read a whole check that the
    // line then went on from with a value's mark, like `unread == 3`.
    let node = if values::starts_value(cursor, names) {
        None
    } else {
        match check(cursor) {
            Ok(check) => match ends(cursor) {
                Ok(timeout) => return Ok(Checked::Node(check, timeout)),
                Err(error) => Some((error, VALUE_MARKS.iter().any(|mark| cursor.peek_mark(mark)))),
            },
            Err(error) => Some((error, false)),
        }
    };
    cursor.rewind(start);
    let value = values::condition(cursor, names).and_then(|cond| Ok((cond, ends(cursor)?)));
    match (value, node) {
        (Ok((cond, _)), Some((node, _))) if !cond.uses_values() => Err(node),
        (Ok((cond, timeout)), _) => Ok(Checked::Value(cond, timeout)),
        (Err(value), Some((node, went_on))) if node.column > value.column && !went_on => Err(node),
        (Err(value), _) => Err(value),
    }
}

/// Marks only a condition on values has after its left side.
const VALUE_MARKS: &[&str] = &["==", "!=", ">", "<", "+", "-", "*", "/", "|", "."];

fn known() -> &'static str {
    "a line is let, click, double/triple/right/middle click, hover, unhover, move, long press, tap, focus, type, press, \
     clear, set, choose, scroll, drag, drop, menu, menus, resize, wait, wait for, wait for idle, expect, assume, shot, \
     tree, compare, check accessibility, record, stop record, settle, back, home, tap os, wait for window or \
     close window"
}

/// A name in quotes after a step that saves something.
fn name(cursor: &mut Cursor, step: &str) -> Result<String, Error> {
    cursor.string(&format!("a name in quotes, like {step} \"after\""))
}

/// `"Accounts" to close within 3s`, after `wait for window`.
fn wait_for_window(cursor: &mut Cursor) -> Result<steps::WaitWindow, Error> {
    let window = cursor.string("the window's title in quotes, like wait for window \"Accounts\"")?;
    let gone = if cursor.eat("to") {
        cursor.expect("close")?;
        true
    } else {
        false
    };
    let timeout = within(cursor)?.unwrap_or(steps::UNTIL_TIMEOUT);
    Ok(steps::WaitWindow { window, gone, timeout })
}

/// `within 3s`, when it's there.
fn within(cursor: &mut Cursor) -> Result<Option<u64>, Error> {
    if cursor.eat("within") { cursor.duration("how long to wait at most").map(Some) } else { Ok(None) }
}

fn click(cursor: &mut Cursor, button: Button, count: u32) -> Result<Step, Error> {
    let place = place(cursor)?;
    let modifiers = modifiers(cursor)?;
    let os = finger(cursor)?;
    Ok(Step::Click(Click { place, button, count, modifiers, os }))
}

/// `like a finger` at a pointer step's end: the OS plays it, not the app.
fn finger(cursor: &mut Cursor) -> Result<bool, Error> {
    if !cursor.eat("like") {
        return Ok(false);
    }
    cursor.expect("a")?;
    cursor.expect("finger")?;
    Ok(true)
}

/// `with cmd-shift`, when it's there.
fn modifiers(cursor: &mut Cursor) -> Result<Option<String>, Error> {
    if !cursor.eat("with") {
        return Ok(None);
    }
    cursor.chunk("the keys held, like with cmd or with cmd-shift").map(|(_, keys)| Some(keys.to_owned()))
}

/// A point in the window (`at 120, 40`, or `120, 40` where it can't be a
/// node), or a node and maybe where in it (`#volume at 30%`, `#pad at
/// 25%, 50%`).
fn place(cursor: &mut Cursor) -> Result<Place, Error> {
    if cursor.eat("at") || cursor.peek_number() {
        return Ok(Place::Point(point(cursor)?));
    }
    let node = cursor.target()?;
    let at = if cursor.eat("at") {
        let x = cursor.percent("a point in a node")?;
        Some(if cursor.eat_mark(",") {
            At::Point { x, y: cursor.percent("how far down the node")? }
        } else {
            At::Along(x)
        })
    } else {
        None
    };
    Ok(Place::Node { node, at })
}

/// `x, y` in points.
fn point(cursor: &mut Cursor) -> Result<Point, Error> {
    let x = cursor.number("a point, x and y in points, like 120, 40")? as f32;
    cursor.expect_mark(",")?;
    let y = cursor.number("the point's y")? as f32;
    Ok(Point { x, y })
}

fn scroll(cursor: &mut Cursor) -> Result<Scroll, Error> {
    let ways = ["up", "down", "by", "to", "until"];
    let place = match cursor.peek_word() {
        Some(word) if ways.contains(&word) => None,
        _ => Some(place(cursor)?),
    };
    let mut scroll = Scroll { place, ..Scroll::at(0., 0., 0., 0.) };
    let way = cursor.word("which way: up 2, down 2, by 0, 120, to top or until #node")?;
    match way {
        "up" | "down" => {
            let ticks = cursor.number("how many wheel ticks")? as f32;
            scroll.ticks = Some(if way == "up" { -ticks } else { ticks });
        }
        "by" => {
            let by = point(cursor)?;
            (scroll.dx, scroll.dy) = (by.x, by.y);
        }
        "to" => {
            scroll.to = Some(match cursor.word("an edge: top, bottom, left or right")? {
                "top" => Edge::Top,
                "bottom" => Edge::Bottom,
                "left" => Edge::Left,
                "right" => Edge::Right,
                other => {
                    return Err(cursor.error(format!(
                        "scroll to an edge (top, bottom, left or right), not {other}; scroll until #node scrolls to a node"
                    )));
                }
            });
        }
        "until" => {
            scroll.until = Some(cursor.target()?);
            scroll.timeout = within(cursor)?.unwrap_or(steps::SCROLL_TIMEOUT);
        }
        other => {
            return Err(cursor.error(format!("scroll up, down, by, to or until, not {other}")));
        }
    }
    Ok(scroll)
}

fn drag(cursor: &mut Cursor) -> Result<Drag, Error> {
    let from = place(cursor)?;
    let mut drag =
        Drag { from, to: None, by: None, moves: steps::DRAG_MOVES, duration: None, modifiers: None, os: false };
    if cursor.eat("to") {
        drag.to = Some(place(cursor)?);
    } else if cursor.eat("by") {
        drag.by = Some(point(cursor)?);
    } else {
        return Err(cursor.expected("to and where it goes, or by and how far"));
    }
    loop {
        if cursor.eat("over") {
            drag.duration = Some(cursor.duration("how long the drag takes")?);
        } else if cursor.peek_word() == Some("with") {
            drag.modifiers = modifiers(cursor)?;
        } else if cursor.peek_word() == Some("like") {
            drag.os = finger(cursor)?;
        } else {
            return Ok(drag);
        }
    }
}

fn compare(cursor: &mut Cursor) -> Result<Compare, Error> {
    let mut compare = Compare::window(name(cursor, "compare")?);
    loop {
        if cursor.eat("of") {
            compare.node = Some(cursor.target()?);
        } else if cursor.eat("tolerance") {
            let at = cursor.here();
            let tolerance = cursor.count("how far a pixel may be off, 0 to 255")?;
            compare.tolerance = u8::try_from(tolerance)
                .map_err(|_| cursor.error_at(at, format!("tolerance {tolerance} should be 0 to 255")))?;
        } else if cursor.eat("allow") {
            compare.allow_percent = cursor.percent("how many pixels may differ")?;
        } else if cursor.eat("mask") {
            compare.mask.push(cursor.target()?);
        } else {
            return Ok(compare);
        }
    }
}

/// Checks a step the way a steps file's is checked: written as JSON and read
/// back.
pub(super) fn check_step(step: &Step) -> Result<(), String> {
    let text = Value::Array(vec![serde_json::to_value(step).map_err(|error| error.to_string())?]).to_string();
    steps::parse(&text).map(drop).map_err(|problem| match problem.strip_prefix("step 1 (") {
        // It names the step `step 1`, in a list of one.
        Some(rest) => rest.split_once("): ").map_or(problem.clone(), |(_, said)| said.to_owned()),
        None => problem,
    })
}

/// A recording's name names its file.
fn check_record_name(name: &str) -> Result<(), String> {
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ');
    if name.is_empty() || name.starts_with('.') || !name.chars().all(fine) {
        return Err(format!(
            "{name:?} can't name a recording: use letters, digits, spaces, '-', '_' and '.', not first"
        ));
    }
    Ok(())
}

/// No two of a test's shots, trees, menus, compares and recordings share a
/// name, and only a running recording stops.
pub(super) fn check_names(lines: &[Line]) -> Result<(), (usize, String)> {
    let mut names: Vec<(&str, &str, usize)> = Vec::new();
    let mut recording: Vec<&str> = Vec::new();
    for line in leaves(lines) {
        let named = match &line.action {
            Action::Step(
                Step::Shot(name) | Step::Menus(name) | Step::Tree(name) | Step::Compare(Compare { name, .. }),
            ) => Some((name.as_str(), "a shot, menus, tree or compare")),
            Action::Record { name, .. } => Some((name.as_str(), "a recording")),
            _ => None,
        };
        if let Some((name, kind)) = named {
            if let Some((_, other, at)) = names.iter().find(|(seen, _, _)| *seen == name) {
                return Err((line.line, format!("there's already {other} called {name:?}, on line {at}")));
            }
            names.push((name, kind, line.line));
        }
        match &line.action {
            Action::Record { name, .. } => recording.push(name),
            Action::StopRecord(name) => {
                let Some(at) = recording.iter().position(|running| running == name) else {
                    return Err((line.line, format!("no recording called {name:?} is running")));
                };
                recording.remove(at);
            }
            // A name with a value in it is known as the line plays.
            Action::Step(_)
            | Action::Settle(_)
            | Action::Value(_)
            | Action::Call(_)
            | Action::Block(_)
            | Action::Return(_)
            | Action::Fill(_) => {}
        }
    }
    Ok(())
}

/// The lines that aren't blocks, blocks' lines in their place.
fn leaves(lines: &[Line]) -> Vec<&Line> {
    lines
        .iter()
        .flat_map(|line| match &line.action {
            Action::Block(block) => leaves(&block.lines),
            Action::Fill(fill) => match &*fill.action {
                Action::Block(block) => leaves(&block.lines),
                _ => vec![line],
            },
            _ => vec![line],
        })
        .collect()
}
