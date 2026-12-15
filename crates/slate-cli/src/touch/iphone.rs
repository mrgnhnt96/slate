//! A real iPhone, touched through CoreDevice's HID service from the Mac:
//! nothing is installed on the phone and nothing is signed, and the Mac's
//! own cursor and keyboard are never used. Apple opened that service to
//! the Mac in iOS 27; an older phone answers `CoreDeviceError 9021`.
//!
//! The touches come from a Python worker, [`WORKER`], run with
//! [pymobiledevice3](https://github.com/doronz88/pymobiledevice3) through
//! `uv`. It opens a userspace tunnel to the phone and a touch session once,
//! then plays one JSON request a line, so a tap costs a round trip, not a
//! tunnel. It starts at the first touch and stops when the connection's
//! client is dropped.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Element, Touch, Units, edge_swipe_back};
use crate::connect::Tools;
use crate::procs::{self, Host};

/// The worker's source, given to `python -c` with the phone's udid.
pub const WORKER: &str = include_str!("iphone_hid.py");

/// The pymobiledevice3 the worker was written and proven against.
pub const PYMOBILEDEVICE3: &str = "pymobiledevice3==11.41.2";

/// How to install uv, which runs the worker.
pub const INSTALL_UV: &str = "brew install uv";

/// The first iOS whose HID service takes touches from the Mac.
pub const FIRST_IOS: u32 = 27;

/// How long the worker gets to say it's ready: the first time, uv fetches
/// pymobiledevice3 and Python 3.13.
const START: Duration = Duration::from_secs(180);

/// How long one request gets, a long press or a slow drag included.
const REQUEST: Duration = Duration::from_secs(30);

/// The Home button: HID's consumer page, its Menu usage.
const HOME: (u32, u32) = (0x0C, 0x40);

/// The largest place on the HID touchscreen, across or down.
const HID_MAX: f64 = 65535.;

/// A worker that plays requests, one at a time.
pub trait Worker: Send {
    /// Sends a request and gives its answer, or why there's none.
    fn ask(&mut self, request: &Value, timeout: Duration) -> Result<Value, String>;
}

/// Starts a worker for a udid: gives it with its first line, the one that
/// says it's ready.
pub type Start = Box<dyn Fn(&str) -> Result<(Box<dyn Worker>, Value), String> + Send>;

/// A real iPhone on iOS 27 or later, in points, upright or turned.
pub struct Iphone {
    udid: String,
    state: Mutex<State>,
}

struct State {
    tools: Box<dyn Tools + Send>,
    start: Start,
    running: Option<Running>,
}

struct Running {
    worker: Box<dyn Worker>,
    /// The screen's width and height in points, upright.
    upright: (u32, u32),
}

impl Iphone {
    pub fn new(udid: String, tools: Box<dyn Tools + Send>) -> Self {
        Self::with_worker(udid, tools, Box::new(Process::start))
    }

    pub fn with_worker(udid: String, tools: Box<dyn Tools + Send>, start: Start) -> Self {
        Self { udid, state: Mutex::new(State { tools, start, running: None }) }
    }

    /// Sends a request to the worker, starting it first when it isn't
    /// running. A worker that fails a request is stopped, so the next one
    /// starts afresh: a lost tunnel or a locked phone doesn't come back.
    fn ask(&self, request: Value) -> Result<(Value, (u32, u32)), String> {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.running.is_none() {
            state.running = Some(self.start(&mut state)?);
        }
        let running = state.running.as_mut().expect("started");
        let upright = running.upright;
        match running.worker.ask(&request, REQUEST) {
            Ok(answer) if answer["error"].is_null() => Ok((answer, upright)),
            Ok(answer) => {
                state.running = None;
                Err(format!("{}: {}", request["op"].as_str().unwrap_or("request"), text(&answer["error"])))
            }
            Err(why) => {
                state.running = None;
                Err(why)
            }
        }
    }

    /// Checks the phone runs an iOS whose HID service takes touches, makes
    /// sure the developer disk image is mounted, and starts the worker.
    fn start(&self, state: &mut State) -> Result<Running, String> {
        let listed =
            state.tools.run("xcrun", &words(&["devicectl", "list", "devices", "-q", "--json-output", "-"]), &[]);
        // An unread version isn't a reason to stop: the worker says what's wrong.
        if let Some((name, version)) = listed.ok().and_then(|listed| ios_version(&listed, &self.udid)) {
            let major = version.split('.').next().and_then(|major| major.parse::<u32>().ok());
            if major.is_some_and(|major| major < FIRST_IOS) {
                return Err(format!(
                    "{name} runs iOS {version}; touches from the Mac reach an iPhone on iOS {FIRST_IOS} or later, \
                     through CoreDevice's HID service. Older phones need an XCUITest runner slate doesn't have yet"
                ));
            }
        }
        // The disk image goes away when the phone restarts.
        let mount = ["devicectl", "device", "info", "ddiServices", "--device", &self.udid, "--auto-mount-ddis"];
        state
            .tools
            .run("xcrun", &words(&mount), &[])
            .map_err(|why| format!("mounting the developer disk image: {why}"))?;
        let (worker, ready) = (state.start)(&self.udid)?;
        if !ready["error"].is_null() {
            return Err(format!("the HID worker didn't start: {}", text(&ready["error"])));
        }
        let size = |key: &str| ready[key].as_u64().map(|n| n as u32).filter(|n| *n > 0);
        let (Some(width), Some(height)) = (size("width"), size("height")) else {
            return Err(format!("the HID worker didn't give the screen's size: {ready}"));
        };
        Ok(Running { worker, upright: (width, height) })
    }

    /// How SpringBoard is turned now, and the upright screen.
    fn turned(&self) -> Result<(Orientation, (u32, u32)), String> {
        let (answer, upright) = self.ask(json!({ "op": "orientation" }))?;
        Ok((Orientation::from(answer["orientation"].as_u64().unwrap_or(1)), upright))
    }

    /// A point on the screen as it's turned, as a place on the HID
    /// touchscreen, which is always upright.
    fn place(&self, (x, y): (i32, i32)) -> Result<[u32; 2], String> {
        let (orientation, upright) = self.turned()?;
        Ok(hid_place(orientation.upright((x as f64, y as f64), upright), upright))
    }
}

impl Touch for Iphone {
    fn name(&self) -> String {
        format!("the HID service of iPhone {}", self.udid)
    }

    fn units(&self) -> Units {
        Units::Points
    }

    fn screen(&self) -> Result<(u32, u32), String> {
        let (orientation, (width, height)) = self.turned()?;
        Ok(if orientation.is_landscape() { (height, width) } else { (width, height) })
    }

    fn tap(&self, x: i32, y: i32, count: u32) -> Result<(), String> {
        let at = self.place((x, y))?;
        self.ask(json!({ "op": "tap", "at": at, "count": count.max(1) })).map(drop)
    }

    fn swipe(&self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<(), String> {
        let (orientation, upright) = self.turned()?;
        let place = |(x, y): (i32, i32)| hid_place(orientation.upright((x as f64, y as f64), upright), upright);
        self.ask(json!({ "op": "drag", "from": place(from), "to": place(to), "ms": ms })).map(drop)
    }

    fn key(&self, key: &str) -> Result<(), String> {
        let usage = super::hid_code(key)
            .ok_or_else(|| format!("{key} isn't a key slate knows: give its HID usage code, such as 40 for Return"))?;
        self.ask(json!({ "op": "key", "usage": usage })).map(drop)
    }

    fn back(&self) -> Result<(), String> {
        edge_swipe_back(self)
    }

    fn home(&self) -> Result<(), String> {
        self.ask(json!({ "op": "button", "page": HOME.0, "code": HOME.1, "hold": 0.05 })).map(drop)
    }

    fn elements(&self) -> Result<Vec<Element>, String> {
        Err("slate can't read a real iPhone's screen yet, so tap os doesn't work on one; \
             tap the place like a finger instead"
            .into())
    }
}

/// How SpringBoard is turned, as `getInterfaceOrientation` says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Portrait,
    UpsideDown,
    /// Turned so the bottom of the phone is on the right.
    HomeRight,
    /// Turned so the bottom of the phone is on the left.
    HomeLeft,
}

impl From<u64> for Orientation {
    fn from(value: u64) -> Self {
        match value {
            2 => Self::UpsideDown,
            3 => Self::HomeRight,
            4 => Self::HomeLeft,
            _ => Self::Portrait,
        }
    }
}

impl Orientation {
    fn is_landscape(self) -> bool {
        matches!(self, Self::HomeRight | Self::HomeLeft)
    }

    /// A point on the screen as it's turned, where it is on the screen
    /// upright, `(width, height)` points.
    fn upright(self, (x, y): (f64, f64), (width, height): (u32, u32)) -> (f64, f64) {
        let (width, height) = (width as f64, height as f64);
        match self {
            Self::Portrait => (x, y),
            Self::UpsideDown => (width - x, height - y),
            Self::HomeRight => (width - y, x),
            Self::HomeLeft => (y, height - x),
        }
    }
}

/// A point on the upright screen as a place on the HID touchscreen:
/// 0..65535 across and down.
fn hid_place((x, y): (f64, f64), (width, height): (u32, u32)) -> [u32; 2] {
    let along = |at: f64, size: u32| (at / size as f64 * HID_MAX).round().clamp(0., HID_MAX) as u32;
    [along(x, width), along(y, height)]
}

/// The name and iOS version `devicectl list devices` gives a phone.
fn ios_version(listed: &str, udid: &str) -> Option<(String, String)> {
    let listed: Value = serde_json::from_str(listed).ok()?;
    let device = listed["result"]["devices"].as_array()?.iter().find(|device| {
        device["hardwareProperties"]["udid"].as_str().is_some_and(|each| each.eq_ignore_ascii_case(udid))
    })?;
    let properties = &device["deviceProperties"];
    let version = properties["osVersionNumber"].as_str()?.to_owned();
    Some((properties["name"].as_str().unwrap_or(udid).to_owned(), version))
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|word| (*word).to_owned()).collect()
}

fn text(value: &Value) -> String {
    value.as_str().map_or_else(|| value.to_string(), str::to_owned)
}

/// The worker as a process: `uv run … python -c <WORKER> <udid>`, its
/// answers read on a thread so a request can time out. It runs in a
/// process group of its own, with the Python uv starts, and is listed with
/// slate's other processes while it runs, so a crash or a Ctrl-C doesn't
/// leave it behind.
struct Process {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    log: PathBuf,
    listed: Option<String>,
}

impl Process {
    fn start(udid: &str) -> Result<(Box<dyn Worker>, Value), String> {
        let log = log_path(udid);
        let stderr = std::fs::File::create(&log).map_err(|error| format!("making {}: {error}", log.display()))?;
        let args = [
            "run",
            "--quiet",
            "--no-project",
            "--python",
            "3.13",
            "--with",
            PYMOBILEDEVICE3,
            "python",
            "-c",
            WORKER,
            udid,
        ];
        let mut child = Command::new("uv")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(stderr)
            .process_group(0)
            .spawn()
            .map_err(|error| {
                format!("running uv: {error}\nuv runs slate's iPhone touches; install it with: {INSTALL_UV}")
            })?;
        // Listed with the worker's file name in place of its source.
        let command = args.map(|arg| if arg == WORKER { "iphone_hid.py" } else { arg }).map(str::to_owned).to_vec();
        let listed = procs::list(procs::New {
            pid: Some(child.id()),
            started: procs::now(),
            command: [vec!["uv".to_owned()], command].concat(),
            device: Some(procs::Device { kind: procs::Kind::Iphone, id: udid.to_owned() }),
            warm: None,
            stop: None,
            by: None,
        });
        let stdout = child.stdout.take().expect("piped");
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        let mut process = Process { child, stdin, lines, log, listed };
        let ready = process.read(START).map_err(|why| format!("the HID worker didn't start: {why}"))?;
        Ok((Box::new(process), ready))
    }

    fn read(&mut self, timeout: Duration) -> Result<Value, String> {
        let line = match self.lines.recv_timeout(timeout) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => {
                return Err(format!("no answer in {}s{}", timeout.as_secs(), self.tail()));
            }
            Err(RecvTimeoutError::Disconnected) => return Err(format!("it stopped{}", self.tail())),
        };
        serde_json::from_str(&line).map_err(|error| format!("it said {line:?}: {error}"))
    }

    /// The end of the worker's log, for a message.
    fn tail(&self) -> String {
        let log = std::fs::read_to_string(&self.log).unwrap_or_default();
        let lines: Vec<&str> = log.lines().filter(|line| !line.trim().is_empty()).collect();
        let tail = lines[lines.len().saturating_sub(5)..].join("\n");
        match tail.is_empty() {
            true => format!(" (its log: {})", self.log.display()),
            false => format!(":\n{tail}\n(its log: {})", self.log.display()),
        }
    }
}

impl Worker for Process {
    fn ask(&mut self, request: &Value, timeout: Duration) -> Result<Value, String> {
        let stdin = self.stdin.as_mut().ok_or("the HID worker's input is closed")?;
        writeln!(stdin, "{request}")
            .and_then(|()| stdin.flush())
            .map_err(|error| format!("the HID worker: {error}{}", self.tail()))?;
        self.read(timeout).map_err(|why| format!("the HID worker: {why}"))
    }
}

impl Drop for Process {
    /// Closes the worker's input, so it ends the touch session and the
    /// tunnel itself, and stops its process group when it doesn't in a few
    /// seconds: SIGTERM, then SIGKILL.
    fn drop(&mut self) {
        drop(self.stdin.take());
        let ended = |child: &mut Child, wait: Duration| {
            let deadline = Instant::now() + wait;
            loop {
                if !matches!(child.try_wait(), Ok(None)) {
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        if !ended(&mut self.child, Duration::from_secs(3)) {
            procs::System.signal(self.child.id(), true, false);
            if !ended(&mut self.child, procs::GRACE) {
                procs::System.signal(self.child.id(), true, true);
                let _ = self.child.wait();
            }
        }
        procs::unlist(self.listed.take());
    }
}

/// Where the worker's log goes: next to the connections' logs.
fn log_path(udid: &str) -> PathBuf {
    let logs = crate::connect::connections_dir().map(|dir| dir.join("logs")).unwrap_or_else(|_| std::env::temp_dir());
    let _ = std::fs::create_dir_all(&logs);
    logs.join(format!("iphone-hid-{udid}.log"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Arc;

    const UDID: &str = "00008140-0004510C2E88801C";

    /// `devicectl list devices` with the phone on `version`.
    fn listed(version: &str) -> String {
        json!({"result": {"devices": [{
            "hardwareProperties": {"udid": UDID},
            "deviceProperties": {"name": "Morgans iPhone", "osVersionNumber": version}
        }]}})
        .to_string()
    }

    /// Records the `xcrun` calls, and gives the phone's version.
    #[derive(Clone)]
    struct Xcrun(Arc<Mutex<Vec<String>>>, String);

    impl Tools for Xcrun {
        fn run(&mut self, program: &str, args: &[String], _: &[(String, String)]) -> Result<String, String> {
            self.0.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            Ok(if args.contains(&"list".to_owned()) { self.1.clone() } else { String::new() })
        }
        fn start(&mut self, _: &str, _: &[String], _: &[(String, String)], _: &Path) -> Result<u32, String> {
            unreachable!("the worker isn't started through Tools")
        }
        fn stop(&mut self, _: u32) {}
    }

    /// Answers like the worker, turned to `orientation`, and records each
    /// request but `orientation`.
    struct Fake {
        orientation: u64,
        sent: Arc<Mutex<Vec<Value>>>,
        fail: Option<&'static str>,
    }

    impl Worker for Fake {
        fn ask(&mut self, request: &Value, _: Duration) -> Result<Value, String> {
            if request["op"] == "orientation" {
                return Ok(json!({ "orientation": self.orientation }));
            }
            self.sent.lock().unwrap().push(request.clone());
            Ok(match self.fail {
                Some(why) => json!({ "error": why }),
                None => json!({ "ok": true }),
            })
        }
    }

    struct Phone {
        iphone: Iphone,
        sent: Arc<Mutex<Vec<Value>>>,
        starts: Arc<Mutex<u32>>,
        xcrun: Arc<Mutex<Vec<String>>>,
    }

    fn phone(version: &str, orientation: u64, fail: Option<&'static str>) -> Phone {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let starts = Arc::new(Mutex::new(0));
        let xcrun = Xcrun(Arc::default(), listed(version));
        let (to, counted) = (sent.clone(), starts.clone());
        let start: Start = Box::new(move |udid| {
            assert_eq!(udid, UDID);
            *counted.lock().unwrap() += 1;
            let worker = Fake { orientation, sent: to.clone(), fail };
            Ok((
                Box::new(worker) as Box<dyn Worker>,
                json!({"ready": true, "width": 402, "height": 874, "orientation": orientation}),
            ))
        });
        Phone { iphone: Iphone::with_worker(UDID.into(), Box::new(xcrun.clone()), start), sent, starts, xcrun: xcrun.0 }
    }

    fn sent(phone: &Phone) -> Vec<Value> {
        std::mem::take(&mut *phone.sent.lock().unwrap())
    }

    #[test]
    fn touches_in_points_as_the_hid_touchscreens_places() {
        let phone = phone("27.3", 1, None);
        assert_eq!(phone.iphone.units(), Units::Points);
        assert_eq!(phone.iphone.screen().unwrap(), (402, 874));
        phone.iphone.tap(201, 437, 2).unwrap();
        phone.iphone.swipe((0, 0), (402, 874), 300).unwrap();
        phone.iphone.swipe((100, 200), (100, 200), 800).unwrap();
        phone.iphone.home().unwrap();
        phone.iphone.key("RETURN").unwrap();
        assert_eq!(
            sent(&phone),
            [
                json!({"op": "tap", "at": [32768, 32768], "count": 2}),
                json!({"op": "drag", "from": [0, 0], "to": [65535, 65535], "ms": 300}),
                json!({"op": "drag", "from": [16302, 14997], "to": [16302, 14997], "ms": 800}),
                json!({"op": "button", "page": 12, "code": 64, "hold": 0.05}),
                json!({"op": "key", "usage": 40}),
            ]
        );
        assert_eq!(*phone.starts.lock().unwrap(), 1, "one worker for every touch");
        let xcrun = phone.xcrun.lock().unwrap().clone();
        assert_eq!(
            xcrun,
            [
                "xcrun devicectl list devices -q --json-output -".to_owned(),
                format!("xcrun devicectl device info ddiServices --device {UDID} --auto-mount-ddis"),
            ]
        );
    }

    #[test]
    fn back_swipes_in_from_the_left_edge() {
        let phone = phone("27.3", 1, None);
        phone.iphone.back().unwrap();
        // From x 0 at half the height, to 60% across, over 300 ms.
        assert_eq!(sent(&phone), [json!({"op": "drag", "from": [0, 32768], "to": [39288, 32768], "ms": 300})]);
    }

    #[test]
    fn a_turned_screen_is_touched_upright() {
        // Bottom on the right: the screen is 874 wide, and its top left is
        // the upright screen's top right.
        let phone = phone("27.3", 3, None);
        assert_eq!(phone.iphone.screen().unwrap(), (874, 402));
        phone.iphone.tap(0, 0, 1).unwrap();
        phone.iphone.tap(874, 402, 1).unwrap();
        let at: Vec<Value> = sent(&phone).into_iter().map(|request| request["at"].clone()).collect();
        assert_eq!(at, [json!([65535, 0]), json!([0, 65535])]);
        let left = super::Orientation::HomeLeft.upright((0., 0.), (402, 874));
        assert_eq!(left, (0., 874.), "bottom on the left: the top left is the upright bottom left");
        assert_eq!(super::Orientation::UpsideDown.upright((2., 4.), (402, 874)), (400., 870.));
    }

    #[test]
    fn an_older_iphone_is_refused_before_anything_starts() {
        let old = phone("18.7", 1, None);
        let why = old.iphone.tap(1, 2, 1).unwrap_err();
        assert!(why.contains("Morgans iPhone runs iOS 18.7") && why.contains("iOS 27 or later"), "{why}");
        assert_eq!(*old.starts.lock().unwrap(), 0);
        let unread = phone("", 1, None);
        unread.iphone.tap(1, 2, 1).unwrap();
        assert_eq!(*unread.starts.lock().unwrap(), 1, "a version it can't read doesn't stop it");
    }

    #[test]
    fn a_failed_request_starts_a_new_worker_next_time() {
        let phone = phone("27.3", 1, Some("ConnectionAbortedError: the tunnel closed"));
        let why = phone.iphone.tap(1, 2, 1).unwrap_err();
        assert_eq!(why, "tap: ConnectionAbortedError: the tunnel closed");
        let _ = phone.iphone.tap(1, 2, 1);
        assert_eq!(*phone.starts.lock().unwrap(), 2);
    }

    #[test]
    fn a_worker_that_cant_start_says_why() {
        let start: Start = Box::new(|_| {
            Ok((
                Box::new(Fake { orientation: 1, sent: Arc::default(), fail: None }) as Box<dyn Worker>,
                json!({"error": "opening a tunnel: no device"}),
            ))
        });
        let iphone = Iphone::with_worker(UDID.into(), Box::new(Xcrun(Arc::default(), listed("27.3"))), start);
        let why = iphone.home().unwrap_err();
        assert_eq!(why, "the HID worker didn't start: opening a tunnel: no device");
        assert!(iphone.elements().unwrap_err().contains("can't read a real iPhone's screen"));
        assert!(iphone.key("F13").unwrap_err().contains("HID usage code"));
    }

    #[test]
    fn reads_the_phones_ios_version() {
        assert_eq!(ios_version(&listed("27.3"), &UDID.to_lowercase()), Some(("Morgans iPhone".into(), "27.3".into())));
        assert_eq!(ios_version(&listed("27.3"), "other"), None);
        assert_eq!(ios_version("not json", UDID), None);
    }
}
