//! A real iPhone, touched through CoreDevice's HID service from the Mac:
//! nothing is installed on the phone and nothing is signed, and the Mac's
//! own cursor and keyboard are never used. Apple opened that service to
//! the Mac in iOS 27; an older phone answers `CoreDeviceError 9021`, and is
//! touched through WebDriverAgent instead, an XCUITest runner slate builds
//! for it once (see [`super::iphone_wda`]) and the worker runs.
//!
//! The touches come from a Python worker, [`WORKER`], run with
//! [pymobiledevice3](https://github.com/doronz88/pymobiledevice3). slate
//! installs the pinned pymobiledevice3 once, with `uv`, into an environment
//! of its own in `$SLATE_HOME/iphone`, and runs the worker from it. The
//! worker opens a userspace tunnel to the phone and a touch session, then
//! serves a Unix socket, one JSON request a line, so a tap costs a round
//! trip, not a tunnel.
//!
//! It's kept warm: listed with slate's processes, it keeps running after
//! the run that started it, and the next run reaches it through its socket
//! instead of opening the tunnel again. It stops after [`procs::IDLE`]
//! with no slate connected, when the phone stops answering, on
//! `slate procs --clean`, and when a request fails, so the next touch
//! starts it afresh. The `xcodebuild` it runs WebDriverAgent with is listed
//! as part of it, and stops with it, a worker killed outright included.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Element, Frame, Touch, Units, edge_swipe_back};
use crate::connect::Tools;
use crate::procs;

/// The worker's source, written to [`SCRIPT`] in `$SLATE_HOME/iphone`.
pub const WORKER: &str = include_str!("iphone_hid.py");

/// The file the worker runs from.
const SCRIPT: &str = "iphone_hid.py";

/// The pymobiledevice3 the worker was written and proven against.
pub const PYMOBILEDEVICE3: &str = "pymobiledevice3==11.41.2";

/// How to install uv, which installs pymobiledevice3.
pub const INSTALL_UV: &str = "brew install uv";

/// The first iOS slate reaches a phone on: the worker's tunnel needs it.
pub const FIRST_IOS: u32 = 17;

/// How long a new worker gets to say it's ready: opening the tunnel and
/// the touch session takes about a second and a half, starting
/// WebDriverAgent about fifteen, more when it's first installed.
const START: Duration = Duration::from_secs(180);

/// How long one request gets, a long press or a slow drag included.
const REQUEST: Duration = Duration::from_secs(30);

/// How often a run marks the worker it uses as used, so another `slate`
/// doesn't stop it as idle.
const MARK: Duration = Duration::from_secs(60);

/// The Home button: HID's consumer page, its Menu usage.
const HOME: (u32, u32) = (0x0C, 0x40);

/// The largest place on the HID touchscreen, across or down.
const HID_MAX: f64 = 65535.;

/// How big the worker's log grows, kept from one worker to the next,
/// before a new worker starts it afresh.
const LOG_MAX: u64 = 1 << 20;

/// A worker that plays requests, one at a time.
pub trait Worker: Send {
    /// Sends a request and gives its answer, or why there's none.
    fn ask(&mut self, request: &Value, timeout: Duration) -> Result<Value, String>;
    /// Stops it for good, kept warm or not: it failed, so the next touch
    /// starts a new one.
    fn stop(&mut self) {}
}

/// Gives a worker for a udid, the one kept warm or a new one, with its
/// answer to `hello`: ready, or why not.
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
    /// Whether it touches through WebDriverAgent, which takes points of
    /// the screen as it's turned, not places on the HID touchscreen.
    wda: bool,
}

/// How the worker that's running takes places.
struct Places {
    orientation: Orientation,
    upright: (u32, u32),
    wda: bool,
}

impl Places {
    /// A point on the screen as it's turned, as the worker takes it.
    fn of(&self, (x, y): (i32, i32)) -> Value {
        match self.wda {
            true => json!([x.max(0), y.max(0)]),
            false => json!(hid_place(self.orientation.upright((x as f64, y as f64), self.upright), self.upright)),
        }
    }
}

impl Iphone {
    pub fn new(udid: String, tools: Box<dyn Tools + Send>) -> Self {
        Self::with_worker(udid, tools, Box::new(Warm::start))
    }

    pub fn with_worker(udid: String, tools: Box<dyn Tools + Send>, start: Start) -> Self {
        Self { udid, state: Mutex::new(State { tools, start, running: None }) }
    }

    /// Sends a request to the worker, starting it first when it isn't
    /// running. A worker that fails a request is stopped, kept warm or
    /// not, so the next one starts afresh: a lost tunnel doesn't come back.
    /// One that refuses a touch because the phone is locked is kept: its
    /// tunnel is fine, and the touch goes once the phone is unlocked.
    fn ask(&self, request: Value) -> Result<(Value, (u32, u32), bool), String> {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.running.is_none() {
            state.running = Some(self.start(&mut state)?);
        }
        let running = state.running.as_mut().expect("started");
        let (upright, wda) = (running.upright, running.wda);
        match running.worker.ask(&request, REQUEST) {
            Ok(answer) if answer["error"].is_null() => Ok((answer, upright, wda)),
            Ok(answer) if answer["locked"] == true => {
                Err(format!("{}: {}", request["op"].as_str().unwrap_or("request"), text(&answer["error"])))
            }
            Ok(answer) => {
                running.worker.stop();
                state.running = None;
                Err(format!("{}: {}", request["op"].as_str().unwrap_or("request"), text(&answer["error"])))
            }
            Err(why) => {
                running.worker.stop();
                state.running = None;
                Err(why)
            }
        }
    }

    /// Gets a worker: the one kept warm, else a new one. A new one checks
    /// the phone's iOS and that the developer disk image is mounted, which
    /// goes away when the phone restarts: only then does slate mount it.
    /// A phone older than iOS 27 needs WebDriverAgent built for it: slate
    /// builds it the first time.
    fn start(&self, state: &mut State) -> Result<Running, String> {
        let (mut worker, mut ready) = (state.start)(&self.udid)?;
        if ready["mount"] == true {
            worker.stop();
            let mount = ["devicectl", "device", "info", "ddiServices", "--device", &self.udid, "--auto-mount-ddis"];
            state
                .tools
                .run("xcrun", &words(&mount), &[])
                .map_err(|why| format!("mounting the developer disk image: {why}"))?;
            (worker, ready) = (state.start)(&self.udid)?;
        }
        if ready["wda"] == true {
            worker.stop();
            super::iphone_wda::build(state.tools.as_mut(), &home()?, &self.udid)?;
            (worker, ready) = (state.start)(&self.udid)?;
        }
        let name = ready["name"].as_str().unwrap_or(&self.udid).to_owned();
        if let Some(why) = ready["ios"].as_str().and_then(|version| too_old(&name, version)) {
            worker.stop();
            return Err(why);
        }
        if !ready["error"].is_null() {
            worker.stop();
            // A phone too old for a tunnel gives no version: devicectl does.
            if ready["ios"].is_null() {
                let listed = state.tools.run(
                    "xcrun",
                    &words(&["devicectl", "list", "devices", "-q", "--json-output", "-"]),
                    &[],
                );
                let old = listed.ok().and_then(|listed| ios_version(&listed, &self.udid));
                if let Some(why) = old.and_then(|(name, version)| too_old(&name, &version)) {
                    return Err(why);
                }
            }
            return Err(format!("the HID worker didn't start: {}", text(&ready["error"])));
        }
        let size = |key: &str| ready[key].as_u64().map(|n| n as u32).filter(|n| *n > 0);
        let (Some(width), Some(height)) = (size("width"), size("height")) else {
            worker.stop();
            return Err(format!("the HID worker didn't give the screen's size: {ready}"));
        };
        Ok(Running { worker, upright: (width, height), wda: ready["touch"] == "wda" })
    }

    /// How SpringBoard is turned now, the upright screen, and how the
    /// worker takes places. `touch` says a touch follows straight away: the
    /// worker then checks the lock at the same time, and the touch goes by
    /// that check instead of asking the phone again.
    fn turned(&self, touch: bool) -> Result<Places, String> {
        let request =
            if touch { json!({ "op": "orientation", "touch": true }) } else { json!({ "op": "orientation" }) };
        let (answer, upright, wda) = self.ask(request)?;
        Ok(Places { orientation: Orientation::from(answer["orientation"].as_u64().unwrap_or(1)), upright, wda })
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
        let Places { orientation, upright: (width, height), .. } = self.turned(false)?;
        Ok(if orientation.is_landscape() { (height, width) } else { (width, height) })
    }

    fn tap(&self, x: i32, y: i32, count: u32) -> Result<(), String> {
        let at = self.turned(true)?.of((x, y));
        self.ask(json!({ "op": "tap", "at": at, "count": count.max(1) })).map(drop)
    }

    fn swipe(&self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<(), String> {
        let places = self.turned(true)?;
        self.ask(json!({ "op": "drag", "from": places.of(from), "to": places.of(to), "ms": ms })).map(drop)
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

    /// The frontmost app's elements with a label, read through the
    /// accessibility daemon, framed in points of the screen as it's turned.
    fn elements(&self) -> Result<Vec<Element>, String> {
        let (answer, ..) = self.ask(json!({ "op": "elements" }))?;
        Ok(elements(&answer["elements"]))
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

/// The worker's elements, `{"label": ..., "frame": [x, y, width, height]}`,
/// as slate's: one without a label or a whole frame is left out.
fn elements(listed: &Value) -> Vec<Element> {
    let listed = listed.as_array().map(Vec::as_slice).unwrap_or_default();
    listed
        .iter()
        .filter_map(|element| {
            let label = element["label"].as_str().filter(|label| !label.trim().is_empty())?;
            let frame: Vec<f32> =
                element["frame"].as_array()?.iter().filter_map(Value::as_f64).map(|n| n as f32).collect();
            let [x, y, width, height] = frame[..] else { return None };
            Some(Element { label: label.to_owned(), frame: Frame { x, y, width, height } })
        })
        .collect()
}

/// Why a phone on `version` can't be touched, when it's older than
/// [`FIRST_IOS`]; `None` for a version it can't read.
fn too_old(name: &str, version: &str) -> Option<String> {
    let major = version.split('.').next()?.parse::<u32>().ok()?;
    (major < FIRST_IOS).then(|| {
        format!(
            "{name} runs iOS {version}; slate touches an iPhone on iOS {FIRST_IOS} or later, through a tunnel \
             CoreDevice opens to it"
        )
    })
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

/// A worker kept warm, reached through its socket. Dropping it leaves the
/// worker running for the next run; [`Worker::stop`] stops it.
struct Warm {
    stream: UnixStream,
    reader: BufReader<UnixStream>,
    /// Its entry in slate's list of processes.
    id: Option<String>,
    log: PathBuf,
    marked: Instant,
}

impl Warm {
    /// The worker kept warm for `udid` when one answers, else a new one.
    fn start(udid: &str) -> Result<(Box<dyn Worker>, Value), String> {
        let home = home()?;
        let socket = home.join(format!("hid-{udid}.sock"));
        if socket.as_os_str().len() > 100 {
            return Err(format!("{} is too long for a socket: give SLATE_HOME a shorter path", socket.display()));
        }
        let log = log_path(udid);
        let device = procs::Device { kind: procs::Kind::Iphone, id: udid.to_owned() };
        let version = worker_version();
        for entry in procs::warm(&device, SCRIPT) {
            // One started from another worker's source doesn't know its
            // requests: a new one takes over.
            if !entry.command.contains(&version) {
                procs::retire(&entry.id);
                continue;
            }
            match Self::reach(&socket, &entry.id, entry.pid, &device, &log, REQUEST) {
                Ok(found) => {
                    procs::used(&entry.id);
                    return Ok(found);
                }
                Err(_) => procs::retire(&entry.id),
            }
        }
        let python = python(&home)?;
        let script = home.join(SCRIPT);
        if std::fs::read_to_string(&script).ok().as_deref() != Some(WORKER) {
            std::fs::write(&script, WORKER).map_err(|error| format!("writing {}: {error}", script.display()))?;
        }
        let out = open_log(&log)?;
        let err = out.try_clone().map_err(|error| error.to_string())?;
        // Its socket is the new worker's alone: one an older worker left
        // listening stops it being reached, and it stops when idle.
        let _ = std::fs::remove_file(&socket);
        let idle = procs::IDLE.as_secs().to_string();
        let command: Vec<String> =
            [python.as_path(), &script, Path::new(udid), &socket, Path::new(&idle), Path::new(&version)]
                .map(path_text)
                .to_vec();
        let mut child = Command::new(&command[0])
            .args(&command[1..])
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .process_group(0)
            .spawn()
            .map_err(|error| format!("starting the HID worker: {error}"))?;
        let pid = child.id();
        let id = procs::list(procs::New {
            pid: Some(pid),
            started: procs::now(),
            command,
            device: Some(device.clone()),
            warm: Some(procs::IDLE),
            stop: None,
            by: None,
            part_of: None,
        });
        let begun = Instant::now();
        loop {
            if UnixStream::connect(&socket).is_ok() {
                let id = id.clone().unwrap_or_default();
                let left = START.saturating_sub(begun.elapsed());
                return Self::reach(&socket, &id, Some(pid), &device, &log, left).inspect_err(|_| procs::retire(&id));
            }
            if !matches!(child.try_wait(), Ok(None)) || begun.elapsed() > START {
                id.iter().for_each(|id| procs::retire(id));
                return Err(format!("the HID worker didn't start{}", tail(&log)));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Connects to the worker on `socket` and says hello: it's ready, or
    /// says why not. The worker must be process `pid`, the one listed, and
    /// what it runs for the phone is listed as part of it.
    fn reach(
        socket: &Path,
        id: &str,
        pid: Option<u32>,
        device: &procs::Device,
        log: &Path,
        wait: Duration,
    ) -> Result<(Box<dyn Worker>, Value), String> {
        let stream = UnixStream::connect(socket).map_err(|error| format!("{}: {error}", socket.display()))?;
        let reader = BufReader::new(stream.try_clone().map_err(|error| error.to_string())?);
        let mut warm = Warm { stream, reader, id: Some(id.to_owned()), log: log.to_owned(), marked: Instant::now() };
        let hello = warm.ask(&json!({ "op": "hello" }), wait)?;
        if hello["pid"].as_u64().map(|answered| answered as u32) != pid && hello["error"].is_null() {
            warm.id = None;
            return Err(format!("another process answers on {}", socket.display()));
        }
        if let Some(runner) = runner(&hello, id, device) {
            procs::list_part(runner);
        }
        Ok((Box::new(warm), hello))
    }
}

impl Worker for Warm {
    fn ask(&mut self, request: &Value, timeout: Duration) -> Result<Value, String> {
        if self.marked.elapsed() > MARK {
            self.id.iter().for_each(|id| procs::used(id));
            self.marked = Instant::now();
        }
        let wrote = writeln!(self.stream, "{request}").and_then(|()| self.stream.flush());
        wrote.map_err(|error| format!("the HID worker: {error}{}", tail(&self.log)))?;
        let _ = self.stream.set_read_timeout(Some(timeout.max(Duration::from_millis(1))));
        let mut line = String::new();
        match self.reader.read_line(&mut line) {
            Ok(0) => Err(format!("the HID worker stopped{}", tail(&self.log))),
            Ok(_) => serde_json::from_str(&line).map_err(|error| format!("the HID worker said {line:?}: {error}")),
            Err(error) if matches!(error.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                Err(format!("the HID worker: no answer in {}s{}", timeout.as_secs(), tail(&self.log)))
            }
            Err(error) => Err(format!("the HID worker: {error}{}", tail(&self.log))),
        }
    }

    fn stop(&mut self) {
        if let Some(id) = self.id.take() {
            procs::retire(&id);
        }
    }
}

impl Drop for Warm {
    /// Leaves the worker running, marked used now: it stops itself when
    /// it's gone unused for [`procs::IDLE`].
    fn drop(&mut self) {
        if let Some(id) = &self.id {
            procs::used(id);
        }
    }
}

/// The xcodebuild a worker's hello says it runs WebDriverAgent with, to
/// list as part of the worker `id`.
fn runner(hello: &Value, id: &str, device: &procs::Device) -> Option<procs::New> {
    let runner = &hello["runner"];
    let pid = u32::try_from(runner["pid"].as_u64()?).ok()?;
    let command: Vec<String> =
        runner["command"].as_array()?.iter().filter_map(|word| word.as_str().map(str::to_owned)).collect();
    if command.is_empty() || id.is_empty() {
        return None;
    }
    Some(procs::New {
        pid: Some(pid),
        started: runner["started"].as_u64()?,
        command,
        device: Some(device.clone()),
        warm: None,
        stop: None,
        by: Some(SCRIPT.into()),
        part_of: Some(id.to_owned()),
    })
}

/// Which source a worker runs, as the last word of its command: a hash of
/// [`WORKER`].
fn worker_version() -> String {
    let hash = WORKER
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    format!("worker-{hash:016x}")
}

/// Where the worker, its environment and its socket are kept:
/// `$SLATE_HOME/iphone`.
fn home() -> Result<PathBuf, String> {
    let home = crate::launch::home()?.join("iphone");
    std::fs::create_dir_all(&home).map_err(|error| format!("making {}: {error}", home.display()))?;
    Ok(home)
}

/// The python of the pinned pymobiledevice3's own environment, installed
/// with uv the first time: into a folder of this `slate`'s, moved into
/// place once it's whole, so two runs installing at once don't meet.
fn python(home: &Path) -> Result<PathBuf, String> {
    const INSTALLED: &str = ".installed";
    let version = PYMOBILEDEVICE3.split("==").nth(1).unwrap_or("latest");
    let env = home.join(format!("pymobiledevice3-{version}"));
    let python = env.join("bin").join("python");
    if env.join(INSTALLED).exists() {
        return Ok(python);
    }
    eprintln!("slate: installing {PYMOBILEDEVICE3} for touching iPhones, once…");
    let building = home.join(format!(".pymobiledevice3-{version}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&building);
    let uv = |args: &[&str]| {
        procs::run("uv", &words(args), &[], None).map_err(|why| match which("uv") {
            true => why,
            false => format!("{why}\nuv installs slate's iPhone touches; install it with: {INSTALL_UV}"),
        })
    };
    let building_python = building.join("bin").join("python");
    // uv's own Python, which runs as the `python` it's started as: a
    // framework Python starts again as `Python.app`, and slate's list of
    // processes knows a process by its program's name.
    let result = uv(&["venv", "--quiet", "--managed-python", "--python", "3.13", &path_text(&building)])
        .and_then(|_| {
            uv(&[
                "pip",
                "install",
                "--quiet",
                "--compile-bytecode",
                "--python",
                &path_text(&building_python),
                PYMOBILEDEVICE3,
            ])
        })
        .and_then(|_| std::fs::write(building.join(INSTALLED), PYMOBILEDEVICE3).map_err(|error| error.to_string()));
    if let Err(why) = result {
        let _ = std::fs::remove_dir_all(&building);
        return Err(format!("installing {PYMOBILEDEVICE3}: {why}"));
    }
    if std::fs::rename(&building, &env).is_err() {
        let _ = std::fs::remove_dir_all(&building);
    }
    match env.join(INSTALLED).exists() {
        true => Ok(python),
        false => Err(format!("installing {PYMOBILEDEVICE3}: {} wasn't made", env.display())),
    }
}

/// Whether `program` is on the PATH.
fn which(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The end of the worker's log, for a message.
fn tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(5)..].join("\n");
    match tail.is_empty() {
        true => format!(" (its log: {})", log.display()),
        false => format!(":\n{tail}\n(its log: {})", log.display()),
    }
}

/// Opens the worker's log to add to it, so why the last worker stopped is
/// still there when the next one starts; started afresh past [`LOG_MAX`].
fn open_log(log: &Path) -> Result<std::fs::File, String> {
    let small = std::fs::metadata(log).is_ok_and(|meta| meta.len() < LOG_MAX);
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(small)
        .truncate(!small)
        .open(log)
        .map_err(|error| format!("making {}: {error}", log.display()))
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
    /// request but `orientation`, whether each `orientation` said a touch
    /// follows, and each time it's stopped.
    struct Fake {
        orientation: u64,
        sent: Arc<Mutex<Vec<Value>>>,
        turned: Arc<Mutex<Vec<bool>>>,
        fail: Option<&'static str>,
        stops: Arc<Mutex<u32>>,
    }

    impl Worker for Fake {
        fn ask(&mut self, request: &Value, _: Duration) -> Result<Value, String> {
            if request["op"] == "orientation" {
                self.turned.lock().unwrap().push(request["touch"] == true);
                return Ok(json!({ "orientation": self.orientation }));
            }
            self.sent.lock().unwrap().push(request.clone());
            Ok(match self.fail {
                Some(why) => json!({ "error": why }),
                None if request["op"] == "elements" => json!({ "elements": [
                    {"label": "Allow", "frame": [201, 470, 140, 44.5]},
                    {"label": "  ", "frame": [0, 0, 10, 10]},
                    {"label": "No frame"},
                    {"label": "Half a frame", "frame": [1, 2]},
                    {"frame": [0, 0, 402, 874]},
                ]}),
                None => json!({ "ok": true }),
            })
        }
        fn stop(&mut self) {
            *self.stops.lock().unwrap() += 1;
        }
    }

    struct Phone {
        iphone: Iphone,
        sent: Arc<Mutex<Vec<Value>>>,
        turned: Arc<Mutex<Vec<bool>>>,
        starts: Arc<Mutex<u32>>,
        stops: Arc<Mutex<u32>>,
        xcrun: Arc<Mutex<Vec<String>>>,
    }

    /// A phone whose workers answer hello with `readies`, one a start, the
    /// last again for every start after; devicectl says it runs `listed`.
    fn phone_saying(readies: Vec<Value>, listed_version: &str, fail: Option<&'static str>) -> Phone {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let turned = Arc::new(Mutex::new(Vec::new()));
        let starts = Arc::new(Mutex::new(0));
        let stops = Arc::new(Mutex::new(0));
        let xcrun = Xcrun(Arc::default(), listed(listed_version));
        let (to, turns, counted, stopped) = (sent.clone(), turned.clone(), starts.clone(), stops.clone());
        let start: Start = Box::new(move |udid| {
            assert_eq!(udid, UDID);
            let mut count = counted.lock().unwrap();
            let ready = readies[(*count as usize).min(readies.len() - 1)].clone();
            *count += 1;
            let orientation = ready["orientation"].as_u64().unwrap_or(1);
            let worker = Fake { orientation, sent: to.clone(), turned: turns.clone(), fail, stops: stopped.clone() };
            Ok((Box::new(worker) as Box<dyn Worker>, ready))
        });
        Phone {
            iphone: Iphone::with_worker(UDID.into(), Box::new(xcrun.clone()), start),
            sent,
            turned,
            starts,
            stops,
            xcrun: xcrun.0,
        }
    }

    /// The worker's hello on a phone on `version`.
    fn ready(version: &str, orientation: u64) -> Value {
        json!({"ready": true, "width": 402, "height": 874, "orientation": orientation,
               "ios": version, "name": "Morgans iPhone", "pid": 1})
    }

    fn phone(version: &str, orientation: u64, fail: Option<&'static str>) -> Phone {
        phone_saying(vec![ready(version, orientation)], version, fail)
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
        let turned = phone.turned.lock().unwrap().clone();
        assert_eq!(
            turned,
            [false, true, true, true],
            "tap and swipe have the lock checked as the screen's turn is read"
        );
        assert_eq!(*phone.starts.lock().unwrap(), 1, "one worker for every touch");
        assert!(phone.xcrun.lock().unwrap().is_empty(), "the worker checks the phone, not devicectl");
        assert_eq!(*phone.stops.lock().unwrap(), 0);
    }

    #[test]
    fn reads_the_screen_through_the_worker() {
        let phone = phone("27.3", 1, None);
        let elements = phone.iphone.elements().unwrap();
        let allow = Element { label: "Allow".into(), frame: Frame { x: 201., y: 470., width: 140., height: 44.5 } };
        assert_eq!(elements, [allow], "one without a label or a whole frame is left out");
        assert_eq!(sent(&phone), [json!({"op": "elements"})]);
        let failing = phone_saying(vec![ready("27.3", 1)], "27.3", Some("TimeoutError: axauditd"));
        assert_eq!(failing.iphone.elements().unwrap_err(), "elements: TimeoutError: axauditd");
        assert_eq!(*failing.stops.lock().unwrap(), 1, "a worker whose read failed is stopped");
    }

    #[test]
    fn a_worker_runs_its_own_source() {
        assert!(worker_version().starts_with("worker-"));
        assert_eq!(worker_version(), worker_version());
    }

    #[test]
    fn mounts_the_disk_image_only_when_the_worker_finds_it_missing() {
        let missing = json!({"error": "the developer disk image isn't mounted", "mount": true, "ios": "27.3"});
        let phone = phone_saying(vec![missing, ready("27.3", 1)], "27.3", None);
        phone.iphone.tap(1, 2, 1).unwrap();
        assert_eq!(*phone.starts.lock().unwrap(), 2);
        assert_eq!(*phone.stops.lock().unwrap(), 1, "the worker that found it missing is stopped");
        let xcrun = phone.xcrun.lock().unwrap().clone();
        assert_eq!(xcrun, [format!("xcrun devicectl device info ddiServices --device {UDID} --auto-mount-ddis")]);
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
    fn an_older_iphone_is_refused_before_it_is_touched() {
        let old = phone("16.7", 1, None);
        let why = old.iphone.tap(1, 2, 1).unwrap_err();
        assert!(why.contains("Morgans iPhone runs iOS 16.7") && why.contains("iOS 17 or later"), "{why}");
        assert!(old.sent.lock().unwrap().is_empty());
        assert_eq!(*old.stops.lock().unwrap(), 1, "its worker is stopped");
        let unread = phone("", 1, None);
        unread.iphone.tap(1, 2, 1).unwrap();
        assert_eq!(*unread.starts.lock().unwrap(), 1, "a version it can't read doesn't stop it");
    }

    #[test]
    fn a_phone_before_ios_27_is_touched_in_points_through_webdriveragent() {
        let mut turned = ready("18.7.12", 3);
        turned["touch"] = json!("wda");
        let phone = phone_saying(vec![turned], "18.7.12", None);
        assert_eq!(phone.iphone.screen().unwrap(), (874, 402));
        phone.iphone.tap(10, 20, 2).unwrap();
        phone.iphone.swipe((-5, 30), (400, 30), 300).unwrap();
        phone.iphone.home().unwrap();
        assert_eq!(
            sent(&phone),
            [
                json!({"op": "tap", "at": [10, 20], "count": 2}),
                json!({"op": "drag", "from": [0, 30], "to": [400, 30], "ms": 300}),
                json!({"op": "button", "page": 12, "code": 64, "hold": 0.05}),
            ],
            "points of the screen as it's turned, not HID places"
        );
    }

    #[test]
    fn lists_the_xcodebuild_running_webdriveragent_as_part_of_the_worker() {
        let device = procs::Device { kind: procs::Kind::Iphone, id: "00008020-X".into() };
        let mut hello = ready("18.7.12", 1);
        hello["touch"] = json!("wda");
        hello["runner"] =
            json!({"pid": 456, "started": 1_765_900_000, "command": ["xcodebuild", "test-without-building"]});
        let runner = super::runner(&hello, "worker", &device).unwrap();
        assert_eq!((runner.pid, runner.started), (Some(456), 1_765_900_000));
        assert_eq!(runner.command, ["xcodebuild", "test-without-building"]);
        assert_eq!((runner.part_of.as_deref(), runner.by.as_deref()), (Some("worker"), Some(SCRIPT)));
        assert_eq!(runner.device, Some(device.clone()));
        assert!(runner.warm.is_none(), "it's kept as long as the worker, not on its own");
        assert!(super::runner(&ready("27.3", 1), "worker", &device).is_none(), "nothing runs for the HID service");
        assert!(super::runner(&hello, "", &device).is_none(), "a worker slate couldn't list");
    }

    #[test]
    fn builds_webdriveragent_when_the_worker_finds_none() {
        let unbuilt = json!({"error": "WebDriverAgent isn't built for this phone", "wda": true, "ios": "18.7.12"});
        let phone = phone_saying(vec![unbuilt], "18.7.12", None);
        let why = phone.iphone.tap(1, 2, 1).unwrap_err();
        assert!(why.contains("no Apple Development certificate"), "it went to sign the build: {why}");
        assert_eq!(*phone.stops.lock().unwrap(), 1, "the worker that found none is stopped");
        let ran = phone.xcrun.lock().unwrap().clone();
        assert!(ran[0].starts_with("security find-certificate"), "{ran:?}");
    }

    #[test]
    fn a_phone_too_old_for_a_tunnel_is_told_by_devicectl() {
        let no_tunnel = json!({"error": "opening a tunnel to it: no RSD"});
        let old = phone_saying(vec![no_tunnel.clone()], "16.7", None);
        let why = old.iphone.home().unwrap_err();
        assert!(why.contains("Morgans iPhone runs iOS 16.7"), "{why}");
        assert_eq!(old.xcrun.lock().unwrap().clone(), ["xcrun devicectl list devices -q --json-output -"]);
        let new = phone_saying(vec![no_tunnel], "27.3", None);
        assert_eq!(new.iphone.home().unwrap_err(), "the HID worker didn't start: opening a tunnel to it: no RSD");
    }

    #[test]
    fn a_failed_request_starts_a_new_worker_next_time() {
        let phone = phone("27.3", 1, Some("ConnectionAbortedError: the tunnel closed"));
        let why = phone.iphone.tap(1, 2, 1).unwrap_err();
        assert_eq!(why, "tap: ConnectionAbortedError: the tunnel closed");
        assert_eq!(*phone.stops.lock().unwrap(), 1, "the failed worker is stopped, kept warm or not");
        let _ = phone.iphone.tap(1, 2, 1);
        assert_eq!(*phone.starts.lock().unwrap(), 2);
    }

    #[test]
    fn a_locked_phone_is_said_and_its_worker_kept() {
        /// Refuses every touch: the phone is locked.
        struct Locked(Arc<Mutex<u32>>);
        impl Worker for Locked {
            fn ask(&mut self, request: &Value, _: Duration) -> Result<Value, String> {
                Ok(match request["op"].as_str() {
                    Some("orientation") => json!({ "orientation": 1 }),
                    _ => json!({"error": "Morgans iPhone is locked", "locked": true}),
                })
            }
            fn stop(&mut self) {
                *self.0.lock().unwrap() += 1;
            }
        }
        let (starts, stops) = (Arc::new(Mutex::new(0)), Arc::new(Mutex::new(0)));
        let (counted, stopped) = (starts.clone(), stops.clone());
        let start: Start = Box::new(move |_| {
            *counted.lock().unwrap() += 1;
            Ok((Box::new(Locked(stopped.clone())) as Box<dyn Worker>, ready("27.3", 1)))
        });
        let iphone = Iphone::with_worker(UDID.into(), Box::new(Xcrun(Arc::default(), listed("27.3"))), start);
        assert_eq!(iphone.tap(1, 2, 1).unwrap_err(), "tap: Morgans iPhone is locked");
        assert_eq!(iphone.swipe((1, 2), (3, 4), 300).unwrap_err(), "drag: Morgans iPhone is locked");
        assert_eq!(*stops.lock().unwrap(), 0, "nothing's wrong with the worker: it's kept");
        assert_eq!(*starts.lock().unwrap(), 1);
    }

    #[test]
    fn keeps_the_workers_log_until_it_grows_too_big() {
        let dir = std::env::temp_dir().join(format!("slate-hid-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = dir.join("iphone-hid.log");
        std::fs::write(&log, "12:00:00 SIGTERM: stopping\n").unwrap();
        writeln!(open_log(&log).unwrap(), "12:01:00 listening").unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "12:00:00 SIGTERM: stopping\n12:01:00 listening\n");
        std::fs::write(&log, vec![b'x'; LOG_MAX as usize]).unwrap();
        writeln!(open_log(&log).unwrap(), "12:02:00 listening").unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "12:02:00 listening\n");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_worker_that_cant_start_says_why() {
        let start: Start = Box::new(|_| {
            let fake = Fake {
                orientation: 1,
                sent: Arc::default(),
                turned: Arc::default(),
                fail: None,
                stops: Arc::default(),
            };
            Ok((Box::new(fake) as Box<dyn Worker>, json!({"error": "TimeoutError: touch session", "ios": "27.3"})))
        });
        let iphone = Iphone::with_worker(UDID.into(), Box::new(Xcrun(Arc::default(), listed("27.3"))), start);
        let why = iphone.home().unwrap_err();
        assert_eq!(why, "the HID worker didn't start: TimeoutError: touch session");
        assert_eq!(iphone.elements().unwrap_err(), "the HID worker didn't start: TimeoutError: touch session");
        assert!(iphone.key("F13").unwrap_err().contains("HID usage code"));
    }

    #[test]
    fn reads_the_phones_ios_version() {
        assert_eq!(ios_version(&listed("27.3"), &UDID.to_lowercase()), Some(("Morgans iPhone".into(), "27.3".into())));
        assert_eq!(ios_version(&listed("27.3"), "other"), None);
        assert_eq!(ios_version("not json", UDID), None);
        assert!(too_old("x", "16.7").is_some_and(|why| why.contains("x runs iOS 16.7")));
        assert_eq!(too_old("x", "18.7.12"), None);
        assert_eq!(too_old("x", "27.0"), None);
        assert_eq!(too_old("x", "beta"), None);
    }
}
