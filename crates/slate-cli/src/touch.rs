//! Touches the operating system sends, from the Mac, never from inside the
//! app: a tap, a swipe or Back reaches a permission prompt, the keyboard or
//! a native view the app's own server can't. A step asks for it with
//! `like a finger` (`"os": true`), or falls back to it when the app turns a
//! gesture down without running it (see [`falls_back`]).
//!
//! The backend for a connection comes with its [`Client`]: today an Android
//! phone or emulator, over `adb shell input`.

use std::sync::Mutex;

use slate::steps::{Click, Drag, LongPress, Place, Point, Scroll, Step};
use slate::wire::{TreeAnswer, Window};

use crate::client::{Client, Failure};
use crate::connect::Tools;
use crate::report::Problem;

/// A drag `like a finger` with no duration takes this long, in milliseconds.
pub const DRAG_MS: u64 = 300;

/// A scroll `like a finger` swipes this slowly, so the list doesn't fling
/// far past where the swipe ends.
pub const SCROLL_MS: u64 = 500;

/// What the OS can do to a screen, in device pixels.
pub trait Touch: Send + Sync {
    /// What touches, for messages: `adb -s emulator-5554`.
    fn name(&self) -> String;
    /// The screen's width and height in pixels, the way it's turned now.
    fn screen(&self) -> Result<(u32, u32), String>;
    /// Taps `count` times, one right after another.
    fn tap(&self, x: i32, y: i32, count: u32) -> Result<(), String>;
    /// Presses at `from`, moves to `to` over `ms` and lifts. A press that
    /// doesn't move is a long press.
    fn swipe(&self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<(), String>;
    /// Presses a key by the OS's name for it, such as `KEYCODE_BACK`.
    fn key(&self, key: &str) -> Result<(), String>;
    /// The Back button.
    fn back(&self) -> Result<(), String>;
    /// The Home button.
    fn home(&self) -> Result<(), String>;
}

/// An Android device over `adb -s <serial> shell input`, in physical pixels.
pub struct Android {
    serial: Option<String>,
    tools: Mutex<Box<dyn Tools + Send>>,
}

impl Android {
    pub fn new(serial: Option<String>, tools: Box<dyn Tools + Send>) -> Self {
        Self { serial, tools: Mutex::new(tools) }
    }

    fn shell(&self, command: &[String]) -> Result<String, String> {
        let mut args = Vec::new();
        if let Some(serial) = &self.serial {
            args.extend(["-s".to_owned(), serial.clone()]);
        }
        args.push("shell".to_owned());
        args.extend(command.iter().cloned());
        let mut tools = self.tools.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        tools.run("adb", &args, &[])
    }

    fn input(&self, words: &[String]) -> Result<(), String> {
        let mut command = vec!["input".to_owned()];
        command.extend(words.iter().cloned());
        self.shell(&command).map(drop)
    }
}

impl Touch for Android {
    fn name(&self) -> String {
        match &self.serial {
            Some(serial) => format!("adb -s {serial}"),
            None => "adb".into(),
        }
    }

    fn screen(&self) -> Result<(u32, u32), String> {
        let displays = self.shell(&["dumpsys".into(), "window".into(), "displays".into()])?;
        current_size(&displays).ok_or_else(|| "dumpsys window displays didn't give the screen's size (cur=WxH)".into())
    }

    fn tap(&self, x: i32, y: i32, count: u32) -> Result<(), String> {
        // One shell for all the taps: a shell each would leave them too far
        // apart to count as a double tap.
        let tap = format!("input tap {x} {y}");
        self.shell(&[vec![tap; count.max(1) as usize].join(" && ")]).map(drop)
    }

    fn swipe(&self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<(), String> {
        let words = [from.0, from.1, to.0, to.1].map(|n| n.to_string());
        let mut command = vec!["swipe".to_owned()];
        command.extend(words);
        command.push(ms.to_string());
        self.input(&command)
    }

    fn key(&self, key: &str) -> Result<(), String> {
        self.input(&["keyevent".into(), key.into()])
    }

    fn back(&self) -> Result<(), String> {
        self.key("KEYCODE_BACK")
    }

    fn home(&self) -> Result<(), String> {
        self.key("KEYCODE_HOME")
    }
}

/// The `cur=1080x2340` size from `dumpsys window displays`: the screen as
/// it's turned now.
fn current_size(displays: &str) -> Option<(u32, u32)> {
    let size = displays.split_whitespace().find_map(|word| word.strip_prefix("cur="))?;
    let (width, height) = size.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

/// Whether a step the app turned down with `failure` goes to the OS
/// instead: a gesture the app says it didn't run, because it can't do that
/// gesture (`unsupported`), the node takes no such action (`no_action`) or
/// it's out of the app's view (`out_of_view`). Anything else, such as
/// `failed` or no answer, may have run part of the way, and isn't sent twice.
pub fn falls_back(step: &Step, failure: &Failure) -> bool {
    let refused = matches!(failure.code(), Some("unsupported" | "no_action" | "out_of_view"));
    refused && can_play(step)
}

/// Whether the OS can play a step the app was asked for first: a tap, long
/// press, drag or a scroll by an amount.
pub fn can_play(step: &Step) -> bool {
    match step {
        Step::Press(_) | Step::LongPress(_) => true,
        Step::Click(click) => click.button == slate::steps::Button::Left && click.modifiers.is_none(),
        Step::Drag(drag) => drag.modifiers.is_none(),
        Step::Scroll(scroll) => {
            scroll.until.is_none()
                && scroll.ticks.is_none()
                && scroll.to.is_none()
                && (scroll.dx, scroll.dy) != (0., 0.)
        }
        _ => false,
    }
}

/// Plays a step with the OS: a node is found in the app's tree as it is now
/// and touched where it is on the screen.
pub fn play(client: &Client, touch: &dyn Touch, step: &Step) -> Result<(), Problem> {
    let os = |result: Result<(), String>| result.map_err(|why| Problem::error(format!("{}: {why}", touch.name())));
    match step {
        Step::Back => return os(touch.back()),
        Step::Home => return os(touch.home()),
        _ => {}
    }
    let answer = client.tree()?;
    let screen = touch.screen().map_err(|why| Problem::error(format!("{}: {why}", touch.name())))?;
    let at = |place: &Place| on_screen(place, &answer, screen).map_err(Problem::failure);
    match step {
        Step::Press(node) => {
            let (x, y) = at(&Place::Node { node: node.clone(), at: None })?;
            os(touch.tap(x, y, 1))
        }
        Step::Click(Click { place, count, .. }) => {
            let (x, y) = at(place)?;
            os(touch.tap(x, y, *count))
        }
        Step::LongPress(LongPress { place, duration, .. }) => {
            let point = at(place)?;
            os(touch.swipe(point, point, *duration))
        }
        Step::Drag(Drag { from, to, by, duration, .. }) => {
            let start = at(from)?;
            let end = match (to, by) {
                (Some(to), _) => at(to)?,
                (None, Some(by)) => moved(start, *by, answer.window, screen),
                (None, None) => return Err(Problem::error("a drag needs to or by")),
            };
            os(touch.swipe(start, end, duration.unwrap_or(DRAG_MS)))
        }
        Step::Scroll(scroll) => {
            let Scroll { place, dx, dy, .. } = scroll;
            let start = match place {
                Some(place) => at(place)?,
                None => at(&Place::Point(Point { x: answer.window.width / 2., y: answer.window.height / 2. }))?,
            };
            // Content moves the way the finger does: scrolling down by 300
            // drags the finger up 300.
            let end = moved(start, Point { x: -dx, y: -dy }, answer.window, screen);
            os(touch.swipe(start, end, SCROLL_MS))
        }
        _ => Err(Problem::error(format!("{} can't go to the OS", step.describe()))),
    }
}

/// Where a place in the app is on the screen, in device pixels: a node's
/// middle, or the point `at` names in it, and a point as it is.
pub fn on_screen(place: &Place, answer: &TreeAnswer, screen: (u32, u32)) -> Result<(i32, i32), String> {
    let window = answer.window;
    let point = match place {
        Place::Point(point) => *point,
        Place::Node { node, at } => {
            let tree = answer.tree();
            let node = tree.find(node)?;
            let point = match at {
                Some(at) => at.point(&node.frame),
                None => {
                    let (x, y) = node.frame.center();
                    Point { x, y }
                }
            };
            let shown = (0.0..window.width).contains(&point.x) && (0.0..window.height).contains(&point.y);
            if !shown {
                return Err(format!("{} is out of the window's view; scroll to it first", node.describe()));
            }
            point
        }
    };
    let (x, y) = window.to_screen(point.x, point.y);
    let (x, y) = (x.round() as i32, y.round() as i32);
    if x < 0 || y < 0 || x >= screen.0 as i32 || y >= screen.1 as i32 {
        return Err(format!(
            "{:.0}, {:.0} is off the screen: it's pixel {x}, {y} of {}x{}",
            point.x, point.y, screen.0, screen.1
        ));
    }
    Ok((x, y))
}

/// `start` moved by `by` points, kept on the screen.
fn moved(start: (i32, i32), by: Point, window: Window, screen: (u32, u32)) -> (i32, i32) {
    let along =
        |from: i32, by: f32, size: u32| (from as f32 + by * window.scale).round().clamp(0., size as f32 - 1.) as i32;
    (along(start.0, by.x, screen.0), along(start.1, by.y, screen.1))
}

/// An `adb` that records what it's asked, for tests.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::path::Path;
    use std::sync::Arc;

    /// Records each `adb` call, and answers `dumpsys` with a 1080x2340 screen.
    #[derive(Clone, Default)]
    pub struct Adb(Arc<Mutex<Vec<String>>>);

    impl Tools for Adb {
        fn run(&mut self, program: &str, args: &[String], _: &[(String, String)]) -> Result<String, String> {
            self.0.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            if args.contains(&"dumpsys".to_owned()) {
                return Ok("Display: mDisplayId=0\n  init=1080x2340 440dpi cur=1080x2340 app=1080x2208\n".into());
            }
            Ok(String::new())
        }
        fn start(&mut self, _: &str, _: &[String], _: &[(String, String)], _: &Path) -> Result<u32, String> {
            unreachable!("touches only run adb")
        }
        fn stop(&mut self, _: u32) {}
    }

    /// An Android device on `emulator-5554`, and what it was sent.
    pub fn android() -> (Android, Adb) {
        let adb = Adb::default();
        (Android::new(Some("emulator-5554".into()), Box::new(adb.clone())), adb)
    }

    /// The calls since the last time, and only the touches: not `dumpsys`.
    pub fn calls(adb: &Adb) -> Vec<String> {
        std::mem::take(&mut *adb.0.lock().unwrap())
    }

    /// The `input` commands sent, without `adb -s … shell`.
    pub fn inputs(adb: &Adb) -> Vec<String> {
        calls(adb)
            .into_iter()
            .filter_map(|call| call.split_once(" shell ").map(|(_, input)| input.to_owned()))
            .filter(|input| input.starts_with("input"))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Adb, android, calls};
    use super::*;
    use crate::fake::{Fake, Reply};
    use serde_json::json;

    #[test]
    fn android_sends_adb_input() {
        let (android, adb) = android();
        assert_eq!(android.screen().unwrap(), (1080, 2340));
        android.tap(10, 20, 2).unwrap();
        android.swipe((5, 6), (5, 6), 800).unwrap();
        android.back().unwrap();
        android.home().unwrap();
        assert_eq!(
            calls(&adb),
            [
                "adb -s emulator-5554 shell dumpsys window displays",
                "adb -s emulator-5554 shell input tap 10 20 && input tap 10 20",
                "adb -s emulator-5554 shell input swipe 5 6 5 6 800",
                "adb -s emulator-5554 shell input keyevent KEYCODE_BACK",
                "adb -s emulator-5554 shell input keyevent KEYCODE_HOME",
            ]
        );
        assert_eq!(android.name(), "adb -s emulator-5554");
        assert_eq!(Android::new(None, Box::new(Adb::default())).name(), "adb");
    }

    #[test]
    fn reads_the_current_size_not_the_initial_one() {
        assert_eq!(current_size("init=1080x2340 cur=2340x1080 app=2340x1017"), Some((2340, 1080)));
        assert_eq!(current_size("Display: mDisplayId=0"), None);
    }

    fn answer() -> TreeAnswer {
        let node = |reference: u64, id: &str, x: f32, y: f32| {
            json!({
                "ref": reference, "role": "Button", "id": id, "label": id,
                "frame": {"x": x, "y": y, "width": 60.0, "height": 20.0},
                "enabled": true, "focused": false, "actions": ["press"], "children": []
            })
        };
        serde_json::from_value(json!({
            "rev": 1,
            "window": {"x": 0, "y": 8, "width": 360, "height": 780, "scale": 3},
            "nodes": [{
                "ref": 1, "role": "GenericContainer",
                "frame": {"x": 0.0, "y": 0.0, "width": 360.0, "height": 780.0},
                "enabled": true, "focused": false,
                "children": [node(2, "allow", 100., 200.), node(3, "below", 0., 900.)]
            }]
        }))
        .unwrap()
    }

    #[test]
    fn a_node_lands_at_its_middle_in_device_pixels() {
        let node =
            |id: &str, at: Option<slate::steps::At>| Place::Node { node: slate::tree::Target::Id(id.into()), at };
        // (100 + 30, 8 + 200 + 10) points, three pixels each.
        assert_eq!(on_screen(&node("allow", None), &answer(), (1080, 2340)), Ok((390, 654)));
        let corner = Some(slate::steps::At::Point { x: 0., y: 0. });
        assert_eq!(on_screen(&node("allow", corner), &answer(), (1080, 2340)), Ok((300, 624)));
        assert_eq!(on_screen(&Place::Point(Point { x: 1., y: 2. }), &answer(), (1080, 2340)), Ok((3, 30)));
        let below = on_screen(&node("below", None), &answer(), (1080, 2340)).unwrap_err();
        assert!(below.contains("out of the window's view"), "{below}");
        let off = on_screen(&Place::Point(Point { x: 400., y: 2. }), &answer(), (1080, 2340)).unwrap_err();
        assert!(off.contains("off the screen"), "{off}");
        assert!(on_screen(&node("gone", None), &answer(), (1080, 2340)).unwrap_err().contains("no node"));
    }

    #[test]
    fn plays_each_gesture_as_taps_and_swipes() {
        let tree = serde_json::to_value(answer()).unwrap();
        let fake = Fake::start(move |_| Reply::json(200, tree.clone()));
        let client = Client::new(fake.port, "t");
        let (android, adb) = android();
        let step = |json: serde_json::Value| slate::steps::parse(&format!("[{json}]")).unwrap().remove(0);
        for (json, sent) in [
            (json!({"click": {"node": "allow", "os": true}}), "input tap 390 654"),
            (json!({"press": "allow"}), "input tap 390 654"),
            (json!({"long_press": {"node": "allow", "os": true}}), "input swipe 390 654 390 654 800"),
            (
                json!({"drag": {"from": "allow", "by": {"x": 0, "y": -100}, "os": true}}),
                "input swipe 390 654 390 354 300",
            ),
            (json!({"scroll": {"node": "allow", "dy": 100, "os": true}}), "input swipe 390 654 390 354 500"),
            // Kept on the screen.
            (json!({"scroll": {"node": "allow", "dy": -2000, "os": true}}), "input swipe 390 654 390 2339 500"),
            (json!("back"), "input keyevent KEYCODE_BACK"),
        ] {
            play(&client, &android, &step(json.clone())).unwrap();
            let calls = calls(&adb);
            assert_eq!(calls.last().unwrap(), &format!("adb -s emulator-5554 shell {sent}"), "{json}");
        }
        let missing = play(&client, &android, &step(json!({"click": {"node": "gone", "os": true}}))).unwrap_err();
        assert_eq!(missing.kind, crate::report::Kind::Failure, "{missing:?}");
        assert!(calls(&adb).iter().all(|call| !call.contains("input")), "nothing was touched");
    }

    #[test]
    fn falls_back_only_when_the_app_ran_nothing() {
        let refused = |code: &str| Failure::Server { status: 422, code: code.into(), message: String::new() };
        let press = Step::Press(slate::tree::Target::Id("allow".into()));
        for code in ["unsupported", "no_action", "out_of_view"] {
            assert!(falls_back(&press, &refused(code)), "{code}");
        }
        for code in ["failed", "disabled", "no_node", "stale"] {
            assert!(!falls_back(&press, &refused(code)), "{code}");
        }
        assert!(!falls_back(&press, &Failure::Unreachable("gone".into())));
        let typed = Step::Type("hi".into());
        assert!(!falls_back(&typed, &refused("unsupported")));
        let right = slate::steps::parse(r#"[{"click": {"node": "a", "button": "right"}}]"#).unwrap().remove(0);
        assert!(!falls_back(&right, &refused("unsupported")), "a finger can't right click");
        let edge = slate::steps::parse(r#"[{"scroll": {"node": "a", "to": "bottom"}}]"#).unwrap().remove(0);
        assert!(!falls_back(&edge, &refused("unsupported")), "a swipe can't go to an edge");
    }
}
