//! Touches the operating system sends, from the Mac, never from inside the
//! app: a tap, a swipe or Back reaches a permission prompt, the keyboard or
//! a native view the app's own server can't. A step asks for it with
//! `like a finger` (`"os": true`), or falls back to it when the app turns a
//! gesture down without running it (see [`falls_back`]).
//!
//! The backend for a connection comes with its [`Client`]: an Android phone
//! or emulator over `adb shell input` ([`Android`]), and an iOS simulator
//! over `idb ui` ([`Simulator`]).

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

/// An iOS edge swipe back takes this long, in milliseconds.
pub const BACK_MS: u64 = 300;

/// How to install idb, for a simulator's touches.
pub const INSTALL_IDB: &str = "brew install facebook/fb/idb-companion && pipx install fb-idb";

/// What a backend's places and sizes count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Units {
    /// The screen's own pixels: Android.
    Pixels,
    /// Points, which are a Flutter view's logical pixels: iOS.
    Points,
}

/// What the OS can do to a screen, in the backend's [`Units`].
pub trait Touch: Send + Sync {
    /// What touches, for messages: `adb -s emulator-5554`.
    fn name(&self) -> String;
    /// What the places and sizes it takes and gives count.
    fn units(&self) -> Units;
    /// The screen's width and height, the way it's turned now.
    fn screen(&self) -> Result<(u32, u32), String>;
    /// Taps `count` times, one right after another.
    fn tap(&self, x: i32, y: i32, count: u32) -> Result<(), String>;
    /// Presses at `from`, moves to `to` over `ms` and lifts. A press that
    /// doesn't move is a long press.
    fn swipe(&self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<(), String>;
    /// Presses a key by the OS's name for it, such as `KEYCODE_BACK`, or an
    /// iOS HID usage code, such as `40` for Return.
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

    fn units(&self) -> Units {
        Units::Pixels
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

/// An iOS simulator over `idb ui <command> --udid <udid>`, in points. iOS
/// has no Back button: [`Touch::back`] swipes in from the left edge, the
/// way a person goes back in a navigation stack.
pub struct Simulator {
    /// The simulator as `slate connect --simulator` was given it: its udid,
    /// its name or `booted`.
    device: String,
    state: Mutex<SimulatorState>,
}

struct SimulatorState {
    tools: Box<dyn Tools + Send>,
    /// `device`'s udid, once `simctl list devices` has said it.
    udid: Option<String>,
}

impl Simulator {
    pub fn new(device: String, tools: Box<dyn Tools + Send>) -> Self {
        Self { device, state: Mutex::new(SimulatorState { tools, udid: None }) }
    }

    /// Runs `idb <command> --udid <udid> <rest>`.
    fn idb(&self, command: &[&str], rest: &[String]) -> Result<String, String> {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let udid = match &state.udid {
            Some(udid) => udid.clone(),
            None => {
                let args = ["simctl", "list", "devices", "-j"].map(str::to_owned);
                let listed = state.tools.run("xcrun", &args, &[])?;
                let udid = udid_of(&self.device, &listed)?;
                state.udid = Some(udid.clone());
                udid
            }
        };
        let mut args: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
        args.extend(["--udid".to_owned(), udid]);
        args.extend(rest.iter().cloned());
        state.tools.run("idb", &args, &[]).map_err(|why| idb_failed(&why))
    }

    fn ui(&self, command: &str, rest: &[String]) -> Result<(), String> {
        self.idb(&["ui", command], rest).map(drop)
    }
}

impl Touch for Simulator {
    fn name(&self) -> String {
        let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        format!("idb --udid {}", state.udid.as_deref().unwrap_or(&self.device))
    }

    fn units(&self) -> Units {
        Units::Points
    }

    fn screen(&self) -> Result<(u32, u32), String> {
        let described = self.idb(&["describe"], &["--json".into()])?;
        screen_points(&described).ok_or_else(|| "idb describe didn't give the screen's size in points".into())
    }

    fn tap(&self, x: i32, y: i32, count: u32) -> Result<(), String> {
        for _ in 0..count.max(1) {
            self.ui("tap", &[x.to_string(), y.to_string()])?;
        }
        Ok(())
    }

    fn swipe(&self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<(), String> {
        let seconds = (ms as f64 / 1000.).to_string();
        // A swipe that doesn't move is a tap held down: idb's own long press.
        if from == to {
            return self.ui("tap", &["--duration".into(), seconds, from.0.to_string(), from.1.to_string()]);
        }
        let ends = [from.0, from.1, to.0, to.1].map(|n| n.to_string());
        let mut rest = vec!["--duration".to_owned(), seconds];
        rest.extend(ends);
        self.ui("swipe", &rest)
    }

    fn key(&self, key: &str) -> Result<(), String> {
        let code = hid_code(key)
            .ok_or_else(|| format!("{key} isn't a key idb knows: give its HID usage code, such as 40 for Return"))?;
        self.ui("key", &[code.to_string()])
    }

    fn back(&self) -> Result<(), String> {
        let (width, height) = self.screen()?;
        let middle = (height / 2) as i32;
        self.swipe((0, middle), ((width as f32 * 0.6).round() as i32, middle), BACK_MS)
    }

    fn home(&self) -> Result<(), String> {
        self.ui("button", &["HOME".into()])
    }
}

/// The udid `simctl list devices -j` gives for `device`: the only booted
/// simulator for `booted`, or the one with that udid or name.
fn udid_of(device: &str, listed: &str) -> Result<String, String> {
    let listed: serde_json::Value =
        serde_json::from_str(listed).map_err(|error| format!("simctl list devices -j: {error}"))?;
    let all: Vec<&serde_json::Value> = listed["devices"]
        .as_object()
        .map(|runtimes| runtimes.values().filter_map(|devices| devices.as_array()).flatten().collect())
        .unwrap_or_default();
    let text = |device: &serde_json::Value, key: &str| device[key].as_str().unwrap_or_default().to_owned();
    let booted: Vec<_> = all.iter().filter(|each| text(each, "state") == "Booted").collect();
    if device == "booted" {
        return match booted.as_slice() {
            [one] => Ok(text(one, "udid")),
            [] => Err("no simulator is booted".into()),
            many => {
                let names: Vec<String> = many.iter().map(|each| text(each, "name")).collect();
                Err(format!(
                    "{} simulators are booted ({}): connect with --device <udid> to pick one",
                    many.len(),
                    names.join(", ")
                ))
            }
        };
    }
    let by_udid = all.iter().find(|each| text(each, "udid").eq_ignore_ascii_case(device));
    // A name can be on a simulator for each runtime; the booted one is meant.
    let by_name = || booted.iter().copied().chain(&all).find(|each| text(each, "name") == device);
    by_udid.or_else(by_name).map(|each| text(each, "udid")).ok_or_else(|| format!("simctl has no simulator {device}"))
}

/// The screen's size in points from `idb describe --json`.
fn screen_points(described: &str) -> Option<(u32, u32)> {
    let described: serde_json::Value = serde_json::from_str(described).ok()?;
    let screen = &described["screen_dimensions"];
    let points = |key: &str| screen[key].as_f64().map(|n| n.round() as u32);
    Some((points("width_points")?, points("height_points")?))
}

/// A key's HID usage code: one given as a number, or a few by name.
fn hid_code(key: &str) -> Option<u32> {
    if let Ok(code) = key.parse() {
        return Some(code);
    }
    Some(match key.to_ascii_uppercase().as_str() {
        "RETURN" | "ENTER" => 40,
        "ESCAPE" => 41,
        "BACKSPACE" | "DELETE" => 42,
        "TAB" => 43,
        "SPACE" => 44,
        _ => return None,
    })
}

/// An idb failure, with how to install idb when it isn't there.
fn idb_failed(why: &str) -> String {
    let missing = why.starts_with("running idb:") || why.contains("idb_companion");
    if missing && !why.contains(INSTALL_IDB) {
        return format!("{why}\nidb touches the simulator; install it with: {INSTALL_IDB}");
    }
    why.to_owned()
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
    let units = touch.units();
    let at = |place: &Place| on_screen(place, &answer, screen, units).map_err(Problem::failure);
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
                (None, Some(by)) => moved(start, *by, scale(answer.window, units), screen),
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
            let end = moved(start, Point { x: -dx, y: -dy }, scale(answer.window, units), screen);
            os(touch.swipe(start, end, SCROLL_MS))
        }
        _ => Err(Problem::error(format!("{} can't go to the OS", step.describe()))),
    }
}

/// How many of `units` a point in the window is: the window's scale in
/// pixels, one in points.
fn scale(window: Window, units: Units) -> f32 {
    match units {
        Units::Pixels => window.scale,
        Units::Points => 1.,
    }
}

/// Where a place in the app is on the screen, in `units`: a node's middle,
/// or the point `at` names in it, and a point as it is.
pub fn on_screen(place: &Place, answer: &TreeAnswer, screen: (u32, u32), units: Units) -> Result<(i32, i32), String> {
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
    let (x, y) = Window { scale: scale(window, units), ..window }.to_screen(point.x, point.y);
    let (x, y) = (x.round() as i32, y.round() as i32);
    if x < 0 || y < 0 || x >= screen.0 as i32 || y >= screen.1 as i32 {
        let unit = match units {
            Units::Pixels => "pixel",
            Units::Points => "point",
        };
        return Err(format!(
            "{:.0}, {:.0} is off the screen: it's {unit} {x}, {y} of {}x{}",
            point.x, point.y, screen.0, screen.1
        ));
    }
    Ok((x, y))
}

/// `start` moved by `by` points, `scale` units each, kept on the screen.
fn moved(start: (i32, i32), by: Point, scale: f32, screen: (u32, u32)) -> (i32, i32) {
    let along = |from: i32, by: f32, size: u32| (from as f32 + by * scale).round().clamp(0., size as f32 - 1.) as i32;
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

    /// Records each `xcrun` and `idb` call, and answers `simctl list` with
    /// two simulators, one booted, and `describe` with a 402x874 screen.
    #[derive(Clone, Default)]
    pub struct Idb(pub Arc<Mutex<Vec<String>>>);

    /// `simctl list devices -j` with `kaepora` booted and `spare` not.
    pub const SIMCTL: &str = r#"{"devices": {
        "com.apple.CoreSimulator.SimRuntime.iOS-26-5": [
            {"udid": "10C58C88-F29D-4B4B-9160-338B32728665", "name": "kaepora", "state": "Booted"},
            {"udid": "51D80CAB-402C-404C-97FF-7A7CBFBCEE87", "name": "spare", "state": "Shutdown"}
        ]}}"#;

    impl Tools for Idb {
        fn run(&mut self, program: &str, args: &[String], _: &[(String, String)]) -> Result<String, String> {
            self.0.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            match args.first().map(String::as_str) {
                Some("simctl") => Ok(SIMCTL.into()),
                Some("describe") => Ok(r#"{"screen_dimensions": {"width": 1206, "height": 2622, "density": 3.0,
                    "width_points": 402, "height_points": 874}}"#
                    .into()),
                _ => Ok(String::new()),
            }
        }
        fn start(&mut self, _: &str, _: &[String], _: &[(String, String)], _: &Path) -> Result<u32, String> {
            unreachable!("touches only run idb")
        }
        fn stop(&mut self, _: u32) {}
    }

    /// The booted simulator, and what it was sent.
    pub fn simulator() -> (Simulator, Idb) {
        let idb = Idb::default();
        (Simulator::new("booted".into(), Box::new(idb.clone())), idb)
    }

    /// The `idb ui` commands sent since the last time, without `--udid`.
    pub fn ui(idb: &Idb) -> Vec<String> {
        std::mem::take(&mut *idb.0.lock().unwrap())
            .into_iter()
            .filter(|call| call.starts_with("idb ui "))
            .map(|call| call.replace(" --udid 10C58C88-F29D-4B4B-9160-338B32728665", ""))
            .collect()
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
    use super::fake::{Adb, android, calls, simulator, ui};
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
        assert_eq!(on_screen(&node("allow", None), &answer(), (1080, 2340), Units::Pixels), Ok((390, 654)));
        let corner = Some(slate::steps::At::Point { x: 0., y: 0. });
        assert_eq!(on_screen(&node("allow", corner), &answer(), (1080, 2340), Units::Pixels), Ok((300, 624)));
        assert_eq!(
            on_screen(&Place::Point(Point { x: 1., y: 2. }), &answer(), (1080, 2340), Units::Pixels),
            Ok((3, 30))
        );
        let below = on_screen(&node("below", None), &answer(), (1080, 2340), Units::Pixels).unwrap_err();
        assert!(below.contains("out of the window's view"), "{below}");
        let off =
            on_screen(&Place::Point(Point { x: 400., y: 2. }), &answer(), (1080, 2340), Units::Pixels).unwrap_err();
        assert!(off.contains("off the screen"), "{off}");
        assert!(
            on_screen(&node("gone", None), &answer(), (1080, 2340), Units::Pixels).unwrap_err().contains("no node")
        );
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
    fn a_simulator_sends_idb_ui_in_points() {
        let (simulator, idb) = simulator();
        assert_eq!(simulator.name(), "idb --udid booted");
        assert_eq!(simulator.units(), Units::Points);
        assert_eq!(simulator.screen().unwrap(), (402, 874));
        simulator.tap(10, 20, 2).unwrap();
        simulator.swipe((5, 6), (5, 6), 800).unwrap();
        simulator.swipe((5, 6), (5, 106), 300).unwrap();
        simulator.key("RETURN").unwrap();
        simulator.home().unwrap();
        // No Back button: a swipe in from the left edge, 60% across.
        simulator.back().unwrap();
        let calls = std::mem::take(&mut *idb.0.lock().unwrap());
        let udid = "10C58C88-F29D-4B4B-9160-338B32728665";
        assert_eq!(
            calls,
            [
                "xcrun simctl list devices -j".to_owned(),
                format!("idb describe --udid {udid} --json"),
                format!("idb ui tap --udid {udid} 10 20"),
                format!("idb ui tap --udid {udid} 10 20"),
                format!("idb ui tap --udid {udid} --duration 0.8 5 6"),
                format!("idb ui swipe --udid {udid} --duration 0.3 5 6 5 106"),
                format!("idb ui key --udid {udid} 40"),
                format!("idb ui button --udid {udid} HOME"),
                format!("idb describe --udid {udid} --json"),
                format!("idb ui swipe --udid {udid} --duration 0.3 0 437 241 437"),
            ],
            "simctl is asked for the udid once"
        );
        assert_eq!(simulator.name(), format!("idb --udid {udid}"));
        assert!(simulator.key("F13").unwrap_err().contains("HID usage code"));
    }

    #[test]
    fn finds_the_simulators_udid() {
        let udid = |device: &str| udid_of(device, fake::SIMCTL);
        assert_eq!(udid("booted").unwrap(), "10C58C88-F29D-4B4B-9160-338B32728665");
        assert_eq!(udid("spare").unwrap(), "51D80CAB-402C-404C-97FF-7A7CBFBCEE87");
        assert_eq!(udid("51d80cab-402c-404c-97ff-7a7cbfbcee87").unwrap(), "51D80CAB-402C-404C-97FF-7A7CBFBCEE87");
        assert!(udid("gone").unwrap_err().contains("no simulator gone"));
        let two = fake::SIMCTL.replace("Shutdown", "Booted");
        let problem = udid_of("booted", &two).unwrap_err();
        assert!(
            problem.contains("2 simulators are booted (kaepora, spare)") && problem.contains("--device"),
            "{problem}"
        );
        let none = fake::SIMCTL.replace("\"Booted\"", "\"Shutdown\"");
        assert_eq!(udid_of("booted", &none).unwrap_err(), "no simulator is booted");
    }

    #[test]
    fn says_how_to_install_idb_when_it_isnt_there() {
        struct Missing;
        impl Tools for Missing {
            fn run(&mut self, program: &str, _: &[String], _: &[(String, String)]) -> Result<String, String> {
                match program {
                    "xcrun" => Ok(fake::SIMCTL.into()),
                    _ => Err("running idb: No such file or directory (os error 2)".into()),
                }
            }
            fn start(
                &mut self,
                _: &str,
                _: &[String],
                _: &[(String, String)],
                _: &std::path::Path,
            ) -> Result<u32, String> {
                unreachable!()
            }
            fn stop(&mut self, _: u32) {}
        }
        let simulator = Simulator::new("booted".into(), Box::new(Missing));
        let problem = simulator.tap(1, 2, 1).unwrap_err();
        assert!(problem.contains(INSTALL_IDB), "{problem}");
        let stale = idb_failed("idb ui tap failed (exit status: 1): companion went away");
        assert!(!stale.contains(INSTALL_IDB), "{stale}");
    }

    #[test]
    fn a_node_lands_at_its_middle_in_points_on_ios() {
        let node = Place::Node { node: slate::tree::Target::Id("allow".into()), at: None };
        // (100 + 30, 8 + 200 + 10) points, as they are.
        assert_eq!(on_screen(&node, &answer(), (402, 874), Units::Points), Ok((130, 218)));
        let off = on_screen(&Place::Point(Point { x: 1., y: 900. }), &answer(), (402, 874), Units::Points);
        assert!(off.unwrap_err().contains("point 1, 908 of 402x874"));
        let tree = serde_json::to_value(answer()).unwrap();
        let fake = Fake::start(move |_| Reply::json(200, tree.clone()));
        let client = Client::new(fake.port, "t");
        let (simulator, idb) = simulator();
        let step = |json: serde_json::Value| slate::steps::parse(&format!("[{json}]")).unwrap().remove(0);
        for (json, sent) in [
            (json!({"click": {"node": "allow", "os": true}}), "idb ui tap 130 218"),
            (json!({"long_press": {"node": "allow", "os": true}}), "idb ui tap --duration 0.8 130 218"),
            (
                json!({"drag": {"from": "allow", "by": {"x": 0, "y": -100}, "os": true}}),
                "idb ui swipe --duration 0.3 130 218 130 118",
            ),
            (
                json!({"scroll": {"node": "allow", "dy": -2000, "os": true}}),
                "idb ui swipe --duration 0.5 130 218 130 873",
            ),
        ] {
            play(&client, &simulator, &step(json.clone())).unwrap();
            assert_eq!(ui(&idb), [sent], "{json}");
        }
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
