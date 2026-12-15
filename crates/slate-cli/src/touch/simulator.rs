//! An iOS simulator's touches, sent to `idb_companion` over one gRPC
//! connection kept for the whole run: a tap is one message on a socket
//! that's already open, where `idb ui tap` starts idb's Python command line
//! and connects afresh for each one.
//!
//! - **The companion.** The one idb already runs for the simulator is used
//!   when it answers (idb's `/tmp/idb/state` names its socket). Otherwise
//!   slate starts its own, listed in `slate procs` with the simulator's
//!   udid, and stops it when the run ends ([`crate::procs`]).
//! - **A connection that drops** (the companion was stopped or crashed) is
//!   made again once, starting a new companion when the old one is gone.
//!   A read (the screen's size, what the OS shows) is then asked again. A
//!   gesture is sent again only when it surely never ran: when there was
//!   no connection to send it on. One that broke while it was being sent
//!   may have run, and a tap played twice can flip a toggle back, so that
//!   one fails instead.
//! - **The idb command** (`idb ui tap …`, a process a touch) takes over
//!   when the companion can't be started or reached, and slate says so.
//!   `SLATE_IDB=cli` asks for it from the start.
//!
//! The messages are idb's own (`proto/idb.proto` in facebook/idb, package
//! `idb`), the few fields slate sends and reads, with idb's field numbers.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use http::uri::PathAndQuery;
use tokio::net::UnixStream;
use tonic::transport::{Channel, Endpoint, Uri};

use super::{Element, INSTALL_IDB, Touch, Units, edge_swipe_back, hid_code};
use crate::connect::Tools;
use crate::procs::{self, Device, Kind};
use slate::tree::Frame;

/// Set to `cli` to touch a simulator through the idb command, a process a
/// touch, instead of a connection to its companion.
pub const ROUTE_VAR: &str = "SLATE_IDB";

/// Where idb keeps the companions it started: a JSON list of
/// `{"udid", "pid", "path"}`, `path` being the companion's socket.
const IDB_STATE: &str = "/tmp/idb/state";

/// Where slate's own companions put their sockets and logs. Short, as a
/// socket's path can't be longer than 104 bytes.
const SOCKETS: &str = "/tmp/slate-idb";

/// How long a companion slate started may take to open its socket.
const START_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a read (the screen's size, the OS's screen) may take.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a gesture may take beyond its own length.
const GESTURE_TIMEOUT: Duration = Duration::from_secs(15);

/// How long a double tap's taps are apart, as `idb ui tap` would play two.
const TAPS_APART: f64 = 0.1;

/// An iOS simulator, in points. iOS has no Back button: [`Touch::back`]
/// swipes in from the left edge, the way a person goes back in a
/// navigation stack.
pub struct Simulator {
    /// The simulator as `slate connect --simulator` was given it: its udid,
    /// its name or `booted`.
    device: String,
    state: Mutex<State>,
}

struct State {
    tools: Box<dyn Tools + Send>,
    /// `device`'s udid, once known.
    udid: Option<String>,
    route: Route,
}

enum Route {
    /// The companion is tried at the first touch.
    Untried,
    Companion(Link),
    /// `idb ui …`, a process a touch.
    Cli,
}

/// Something asked of the simulator.
#[derive(Clone, Debug, PartialEq)]
enum Ask {
    Screen,
    Elements,
    Gesture(Gesture),
}

impl Ask {
    fn is_read(&self) -> bool {
        !matches!(self, Ask::Gesture(_))
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Gesture {
    Tap {
        at: (i32, i32),
        count: u32,
    },
    /// A tap held down for `seconds`.
    Hold {
        at: (i32, i32),
        seconds: f64,
    },
    Swipe {
        from: (i32, i32),
        to: (i32, i32),
        seconds: f64,
    },
    /// A key by its HID usage code.
    Key(u32),
    Home,
}

impl Gesture {
    /// How long it lasts on the device.
    fn seconds(&self) -> f64 {
        match self {
            Gesture::Tap { count, .. } => f64::from(count.saturating_sub(1)) * TAPS_APART,
            Gesture::Hold { seconds, .. } | Gesture::Swipe { seconds, .. } => *seconds,
            Gesture::Key(_) | Gesture::Home => 0.,
        }
    }

    /// The companion's HID events for it, as idb's own client sends them.
    fn events(&self) -> Vec<idb::HidEvent> {
        use idb::HidEvent;
        let touch = |(x, y): (i32, i32)| idb::press_action::Action::Touch(idb::Touch { point: Some(point((x, y))) });
        match self {
            Gesture::Tap { at, count } => {
                let mut events = Vec::new();
                for each in 0..(*count).max(1) {
                    if each > 0 {
                        events.push(HidEvent::delay(TAPS_APART));
                    }
                    events.extend([HidEvent::press(touch(*at), idb::DOWN), HidEvent::press(touch(*at), idb::UP)]);
                }
                events
            }
            Gesture::Hold { at, seconds } => vec![
                HidEvent::press(touch(*at), idb::DOWN),
                HidEvent::delay(*seconds),
                HidEvent::press(touch(*at), idb::UP),
            ],
            Gesture::Swipe { from, to, seconds } => vec![HidEvent::swipe(point(*from), point(*to), *seconds)],
            Gesture::Key(code) => {
                let key = || idb::press_action::Action::Key(idb::Key { keycode: u64::from(*code) });
                vec![HidEvent::press(key(), idb::DOWN), HidEvent::press(key(), idb::UP)]
            }
            Gesture::Home => {
                let home = || idb::press_action::Action::Button(idb::Button { button: idb::HOME });
                vec![HidEvent::press(home(), idb::DOWN), HidEvent::press(home(), idb::UP)]
            }
        }
    }

    /// The `idb ui` commands that play it: `(command, arguments)`.
    fn cli(&self) -> Vec<(&'static str, Vec<String>)> {
        let seconds = |seconds: f64| seconds.to_string();
        let at = |(x, y): (i32, i32)| [x.to_string(), y.to_string()];
        match self {
            Gesture::Tap { at: place, count } => (0..(*count).max(1)).map(|_| ("tap", at(*place).to_vec())).collect(),
            Gesture::Hold { at: place, seconds: held } => {
                let mut rest = vec!["--duration".to_owned(), seconds(*held)];
                rest.extend(at(*place));
                vec![("tap", rest)]
            }
            Gesture::Swipe { from, to, seconds: moving } => {
                let mut rest = vec!["--duration".to_owned(), seconds(*moving)];
                rest.extend(at(*from));
                rest.extend(at(*to));
                vec![("swipe", rest)]
            }
            Gesture::Key(code) => vec![("key", vec![code.to_string()])],
            Gesture::Home => vec![("button", vec!["HOME".to_owned()])],
        }
    }
}

fn point((x, y): (i32, i32)) -> idb::Point {
    idb::Point { x: f64::from(x), y: f64::from(y) }
}

/// What the simulator answered.
#[derive(Debug, PartialEq)]
enum Answer {
    Screen((u32, u32)),
    Elements(Vec<Element>),
    Done,
}

impl Simulator {
    /// Touches through a connection to the simulator's `idb_companion`, or
    /// through the idb command when it can't be reached or `SLATE_IDB=cli`.
    pub fn new(device: String, tools: Box<dyn Tools + Send>) -> Self {
        let cli = std::env::var(ROUTE_VAR).is_ok_and(|route| route == "cli");
        Self::with(device, tools, if cli { Route::Cli } else { Route::Untried })
    }

    /// Touches through the idb command only, a process a touch.
    #[cfg(test)]
    pub fn cli(device: String, tools: Box<dyn Tools + Send>) -> Self {
        Self::with(device, tools, Route::Cli)
    }

    fn with(device: String, tools: Box<dyn Tools + Send>, route: Route) -> Self {
        Self { device, state: Mutex::new(State { tools, udid: None, route }) }
    }

    fn ask(&self, ask: Ask) -> Result<Answer, String> {
        let mut state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.ask(&self.device, &ask)
    }

    fn gesture(&self, gesture: Gesture) -> Result<(), String> {
        self.ask(Ask::Gesture(gesture)).map(drop)
    }
}

impl Drop for Simulator {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Route::Companion(link) = &mut state.route {
            link.companion.stop();
        }
    }
}

impl State {
    fn udid(&mut self, device: &str) -> Result<String, String> {
        if let Some(udid) = &self.udid {
            return Ok(udid.clone());
        }
        // A udid is used as it is: `simctl list` takes longer than a tap.
        let udid = if is_udid(device) && !matches!(self.route, Route::Cli) {
            device.to_ascii_uppercase()
        } else {
            let args = ["simctl", "list", "devices", "-j"].map(str::to_owned);
            udid_of(device, &self.tools.run("xcrun", &args, &[])?)?
        };
        self.udid = Some(udid.clone());
        Ok(udid)
    }

    fn ask(&mut self, device: &str, ask: &Ask) -> Result<Answer, String> {
        let udid = self.udid(device)?;
        if matches!(self.route, Route::Untried) {
            self.route = match Link::open(&udid) {
                Ok(link) => Route::Companion(link),
                Err(why) => {
                    say_cli(&udid, &why);
                    Route::Cli
                }
            };
        }
        if let Route::Companion(link) = &mut self.route {
            match link.ask(ask) {
                Ok(answer) => return Ok(answer),
                Err(Failure::Answered(why)) => return Err(why),
                Err(Failure::Hung(why)) => return Err(why),
                Err(Failure::Lost(why)) if !ask.is_read() => {
                    return Err(format!(
                        "the connection to idb_companion broke while the gesture was being sent ({why}): it may have \
                         run, so it isn't sent again"
                    ));
                }
                Err(Failure::NotSent(why) | Failure::Lost(why)) => match link.reconnect(&udid) {
                    Ok(()) => {
                        eprintln!("slate: the connection to idb_companion dropped ({why}); connected again");
                        return link.ask(ask).map_err(Failure::said);
                    }
                    Err(again) => {
                        link.companion.stop();
                        say_cli(&udid, &format!("{why}; then {again}"));
                        self.route = Route::Cli;
                    }
                },
            }
        }
        self.cli(&udid, ask)
    }

    /// `ask` through the idb command.
    fn cli(&mut self, udid: &str, ask: &Ask) -> Result<Answer, String> {
        let mut idb = |command: &[&str], rest: &[String]| {
            let mut args: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
            args.extend(["--udid".to_owned(), udid.to_owned()]);
            args.extend(rest.iter().cloned());
            self.tools.run("idb", &args, &[]).map_err(|why| idb_failed(&why))
        };
        match ask {
            Ask::Screen => {
                let described = idb(&["describe"], &["--json".into()])?;
                screen_points(&described)
                    .map(Answer::Screen)
                    .ok_or_else(|| "idb describe didn't give the screen's size in points".into())
            }
            Ask::Elements => {
                simulator_elements(&idb(&["ui", "describe-all"], &["--json".into()])?).map(Answer::Elements)
            }
            Ask::Gesture(gesture) => {
                for (command, rest) in gesture.cli() {
                    idb(&["ui", command], &rest)?;
                }
                Ok(Answer::Done)
            }
        }
    }
}

/// Says, once a simulator, that its touches go through the idb command.
fn say_cli(udid: &str, why: &str) {
    eprintln!(
        "slate: can't reach idb_companion for simulator {udid} ({why}); touching it through the idb command instead, \
         a process a touch"
    );
}

/// Whether `device` is a udid, such as `10C58C88-F29D-4B4B-9160-338B32728665`.
fn is_udid(device: &str) -> bool {
    let parts: Vec<&str> = device.split('-').collect();
    parts.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12])
        && parts.iter().all(|part| part.chars().all(|c| c.is_ascii_hexdigit()))
}

impl Touch for Simulator {
    fn name(&self) -> String {
        let state = self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let udid = state.udid.as_deref().unwrap_or(&self.device);
        match &state.route {
            Route::Cli => format!("idb --udid {udid}"),
            Route::Untried | Route::Companion(_) => format!("idb_companion --udid {udid}"),
        }
    }

    fn units(&self) -> Units {
        Units::Points
    }

    fn screen(&self) -> Result<(u32, u32), String> {
        match self.ask(Ask::Screen)? {
            Answer::Screen(size) => Ok(size),
            other => Err(format!("asked for the screen's size, got {other:?}")),
        }
    }

    fn tap(&self, x: i32, y: i32, count: u32) -> Result<(), String> {
        self.gesture(Gesture::Tap { at: (x, y), count })
    }

    fn swipe(&self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<(), String> {
        let seconds = ms as f64 / 1000.;
        // A swipe that doesn't move is a tap held down: idb's own long press.
        if from == to {
            return self.gesture(Gesture::Hold { at: from, seconds });
        }
        self.gesture(Gesture::Swipe { from, to, seconds })
    }

    fn key(&self, key: &str) -> Result<(), String> {
        let code = hid_code(key)
            .ok_or_else(|| format!("{key} isn't a key idb knows: give its HID usage code, such as 40 for Return"))?;
        self.gesture(Gesture::Key(code))
    }

    fn back(&self) -> Result<(), String> {
        edge_swipe_back(self)
    }

    fn home(&self) -> Result<(), String> {
        self.gesture(Gesture::Home)
    }

    fn elements(&self) -> Result<Vec<Element>, String> {
        match self.ask(Ask::Elements)? {
            Answer::Elements(elements) => Ok(elements),
            other => Err(format!("asked for the OS's screen, got {other:?}")),
        }
    }
}

/// Why a call to the companion failed.
#[derive(Debug, PartialEq)]
enum Failure {
    /// There was no connection to send it on: it never reached the
    /// companion.
    NotSent(String),
    /// The connection broke while it was being sent or answered: it may
    /// have run.
    Lost(String),
    /// The companion answered with an error.
    Answered(String),
    /// No answer in time.
    Hung(String),
}

impl Failure {
    fn said(self) -> String {
        match self {
            Failure::NotSent(why) | Failure::Lost(why) | Failure::Answered(why) | Failure::Hung(why) => why,
        }
    }
}

/// The companion a [`Link`] talks to.
struct Companion {
    socket: PathBuf,
    /// Its pid when slate started it; `None` for idb's own.
    ours: Option<u32>,
}

impl Companion {
    /// Stops it when slate started it, takes it off `slate procs`, and
    /// removes its socket and log.
    fn stop(&mut self) {
        if let Some(pid) = self.ours.take() {
            procs::Tracked::default().stop(pid);
            let _ = std::fs::remove_file(&self.socket);
            let _ = std::fs::remove_file(self.socket.with_extension("log"));
        }
    }
}

/// One connection to a simulator's companion.
struct Link {
    /// Runs the connection on a thread of its own, so it notices at once
    /// when the companion goes away.
    runtime: tokio::runtime::Runtime,
    channel: Channel,
    companion: Companion,
    /// How many times a connection couldn't be made, for [`Failure::NotSent`].
    refused: Arc<AtomicU64>,
}

impl Link {
    /// Connects to the companion idb runs for `udid`, or one slate starts.
    fn open(udid: &str) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("slate-idb")
            .enable_all()
            .build()
            .map_err(|error| format!("starting the gRPC runtime: {error}"))?;
        let refused = Arc::new(AtomicU64::new(0));
        let (companion, channel) = find_or_start(&runtime, udid, &refused)?;
        Ok(Self { runtime, channel, companion, refused })
    }

    /// Connects again: to the same companion when it still answers, or to
    /// another one, started when it's gone.
    fn reconnect(&mut self, udid: &str) -> Result<(), String> {
        if let Ok(channel) = self.runtime.block_on(connect(&self.companion.socket, &self.refused)) {
            self.channel = channel;
            return Ok(());
        }
        self.companion.stop();
        let (companion, channel) = find_or_start(&self.runtime, udid, &self.refused)?;
        self.companion = companion;
        self.channel = channel;
        Ok(())
    }

    fn ask(&self, ask: &Ask) -> Result<Answer, Failure> {
        let refused = self.refused.load(Ordering::SeqCst);
        let limit = match ask {
            Ask::Gesture(gesture) => GESTURE_TIMEOUT + Duration::from_secs_f64(gesture.seconds().max(0.)),
            Ask::Screen | Ask::Elements => READ_TIMEOUT,
        };
        let channel = self.channel.clone();
        let answer =
            self.runtime.block_on(async { tokio::time::timeout(limit, call(channel, ask)).await.map_err(|_| limit) });
        match answer {
            Err(limit) => Err(Failure::Hung(format!("idb_companion didn't answer in {}s", limit.as_secs()))),
            Ok(Ok(answer)) => Ok(answer),
            Ok(Err(Called::Status(status))) => {
                let said = format!("idb_companion: {}", status.message());
                Err(if self.refused.load(Ordering::SeqCst) != refused {
                    Failure::NotSent(said)
                } else if is_transport(&status) {
                    Failure::Lost(said)
                } else {
                    Failure::Answered(said)
                })
            }
            Ok(Err(Called::NotReady(why))) => Err(Failure::NotSent(format!("idb_companion: {why}"))),
            Ok(Err(Called::Unread(why))) => Err(Failure::Answered(why)),
        }
    }
}

/// Whether `status` came from the connection, not the companion.
fn is_transport(status: &tonic::Status) -> bool {
    use tonic::Code;
    match status.code() {
        Code::Unavailable | Code::Cancelled => true,
        Code::Unknown => {
            let message = status.message();
            ["transport", "connection", "h2 protocol", "broken pipe"].iter().any(|word| message.contains(word))
        }
        _ => false,
    }
}

/// The companion for `udid`: idb's own when it answers, else one slate
/// starts and lists.
fn find_or_start(
    runtime: &tokio::runtime::Runtime,
    udid: &str,
    refused: &Arc<AtomicU64>,
) -> Result<(Companion, Channel), String> {
    if let Some(socket) = std::fs::read_to_string(IDB_STATE).ok().and_then(|state| idb_socket(&state, udid))
        && let Ok(channel) = runtime.block_on(connect(&socket, refused))
    {
        return Ok((Companion { socket, ours: None }, channel));
    }
    start(runtime, udid, refused)
}

/// Starts a companion for `udid` on a socket of slate's own, and connects.
fn start(
    runtime: &tokio::runtime::Runtime,
    udid: &str,
    refused: &Arc<AtomicU64>,
) -> Result<(Companion, Channel), String> {
    let dir = Path::new(SOCKETS);
    std::fs::create_dir_all(dir).map_err(|error| format!("making {SOCKETS}: {error}"))?;
    // Only this user reaches the companions it starts.
    let _ = std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    sweep(dir);
    let name = format!("{udid}-{}", std::process::id());
    let socket = dir.join(format!("{name}.sock"));
    let log = dir.join(format!("{name}.log"));
    let _ = std::fs::remove_file(&socket);
    let args = ["--udid", udid, "--grpc-domain-sock"].map(str::to_owned);
    let mut args = args.to_vec();
    args.push(socket.to_string_lossy().into_owned());
    let device = Device { kind: Kind::Simulator, id: udid.to_owned() };
    let pid = procs::start("idb_companion", &args, &[], &log, Some(device), None)
        .map_err(|why| format!("{why}; install it with: {INSTALL_IDB}"))?;
    let mut companion = Companion { socket, ours: Some(pid) };
    let begun = Instant::now();
    let mut checked = Instant::now();
    loop {
        if companion.socket.exists()
            && let Ok(channel) = runtime.block_on(connect(&companion.socket, refused))
        {
            return Ok((companion, channel));
        }
        if checked.elapsed() > Duration::from_millis(250) {
            checked = Instant::now();
            if !alive(pid) {
                let why = format!("idb_companion stopped as it started: {}", tail(&log));
                companion.stop();
                return Err(why);
            }
        }
        if begun.elapsed() > START_TIMEOUT {
            let why = format!("idb_companion didn't open its socket in {}s: {}", START_TIMEOUT.as_secs(), tail(&log));
            companion.stop();
            return Err(why);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Removes the sockets and logs of slates that are gone, which were killed
/// before they could: `<udid>-<slate's pid>.sock`. Their companions are
/// stopped by the registry ([`procs::Session`]).
fn sweep(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let running = Command::new("ps").args(["-A", "-o", "pid="]).output().ok();
    let Some(running) = running.filter(|out| out.status.success()) else { return };
    let running: std::collections::HashSet<u32> =
        String::from_utf8_lossy(&running.stdout).split_whitespace().filter_map(|pid| pid.parse().ok()).collect();
    for entry in entries.flatten() {
        let path = entry.path();
        let slate = path.file_stem().and_then(|stem| stem.to_str()).and_then(slate_pid);
        if slate.is_some_and(|pid| !running.contains(&pid)) {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// The slate pid in a socket's or log's name, `<udid>-<pid>`.
fn slate_pid(stem: &str) -> Option<u32> {
    let (udid, pid) = stem.rsplit_once('-')?;
    is_udid(udid).then(|| pid.parse().ok()).flatten()
}

/// Whether `pid` runs, and isn't a process that ended and wasn't waited for.
fn alive(pid: u32) -> bool {
    Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|out| out.status.success() && !String::from_utf8_lossy(&out.stdout).trim_start().starts_with('Z'))
}

/// The last lines of a companion's log, for why it stopped.
fn tail(log: &Path) -> String {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let lines: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
    let last = lines[lines.len().saturating_sub(3)..].join(" / ");
    if last.is_empty() { format!("its log {} is empty", log.display()) } else { last }
}

/// The socket idb's state names for `udid`'s companion.
fn idb_socket(state: &str, udid: &str) -> Option<PathBuf> {
    let state: serde_json::Value = serde_json::from_str(state).ok()?;
    let found = state.as_array()?.iter().find(|companion| companion["udid"].as_str() == Some(udid))?;
    found["path"].as_str().filter(|path| !path.is_empty()).map(PathBuf::from)
}

/// A channel to the companion on `socket`, connected. Each time a
/// connection can't be made, now or when the channel connects again
/// later, `refused` counts it.
async fn connect(socket: &Path, refused: &Arc<AtomicU64>) -> Result<Channel, String> {
    let socket = socket.to_owned();
    let refused = refused.clone();
    // The address is never dialled: the connector below opens the socket.
    let endpoint = Endpoint::from_static("http://idb-companion").connect_timeout(Duration::from_secs(5));
    let connector = tower::service_fn(move |_: Uri| {
        let socket = socket.clone();
        let refused = refused.clone();
        async move {
            match UnixStream::connect(&socket).await {
                Ok(stream) => Ok(hyper_util::rt::TokioIo::new(stream)),
                Err(error) => {
                    refused.fetch_add(1, Ordering::SeqCst);
                    Err(error)
                }
            }
        }
    });
    endpoint.connect_with_connector(connector).await.map_err(|error| format!("connecting: {error}"))
}

/// Why a call failed before or after the companion's answer.
enum Called {
    /// The channel wasn't ready to send.
    NotReady(String),
    Status(tonic::Status),
    /// The answer wasn't what was asked for.
    Unread(String),
}

async fn call(channel: Channel, ask: &Ask) -> Result<Answer, Called> {
    let mut grpc = tonic::client::Grpc::new(channel);
    grpc.ready().await.map_err(|error| Called::NotReady(error.to_string()))?;
    let path = |method: &'static str| PathAndQuery::from_static(method);
    match ask {
        Ask::Screen => {
            let request = tonic::Request::new(idb::TargetDescriptionRequest::default());
            let codec =
                tonic_prost::ProstCodec::<idb::TargetDescriptionRequest, idb::TargetDescriptionResponse>::default();
            let described =
                grpc.unary(request, path("/idb.CompanionService/describe"), codec).await.map_err(Called::Status)?;
            let screen = described.into_inner().target_description.and_then(|target| target.screen_dimensions);
            screen
                .filter(|screen| screen.width_points > 0 && screen.height_points > 0)
                .map(|screen| Answer::Screen((screen.width_points as u32, screen.height_points as u32)))
                .ok_or_else(|| {
                    Called::Unread("idb_companion's describe didn't give the screen's size in points".into())
                })
        }
        Ask::Elements => {
            let request = tonic::Request::new(idb::AccessibilityInfoRequest::default());
            let codec =
                tonic_prost::ProstCodec::<idb::AccessibilityInfoRequest, idb::AccessibilityInfoResponse>::default();
            let info = grpc
                .unary(request, path("/idb.CompanionService/accessibility_info"), codec)
                .await
                .map_err(Called::Status)?;
            simulator_elements(&info.into_inner().json).map(Answer::Elements).map_err(Called::Unread)
        }
        Ask::Gesture(gesture) => {
            let request = tonic::Request::new(tokio_stream::iter(gesture.events()));
            let codec = tonic_prost::ProstCodec::<idb::HidEvent, idb::HidResponse>::default();
            grpc.client_streaming(request, path("/idb.CompanionService/hid"), codec).await.map_err(Called::Status)?;
            Ok(Answer::Done)
        }
    }
}

/// The labelled elements of `idb ui describe-all --json`, which is the
/// companion's `accessibility_info` as it is: each one's `AXLabel` and
/// `frame`, in points.
pub(super) fn simulator_elements(described: &str) -> Result<Vec<Element>, String> {
    let described: serde_json::Value =
        serde_json::from_str(described).map_err(|error| format!("idb ui describe-all --json: {error}"))?;
    let all = described.as_array().ok_or("idb ui describe-all --json didn't give a list")?;
    Ok(all
        .iter()
        .filter_map(|element| {
            let label = element["AXLabel"].as_str().filter(|label| !label.trim().is_empty())?;
            let frame = &element["frame"];
            let number = |key: &str| frame[key].as_f64().map(|n| n as f32);
            let frame = Frame { x: number("x")?, y: number("y")?, width: number("width")?, height: number("height")? };
            (frame.width > 0. && frame.height > 0.).then(|| Element { label: label.to_owned(), frame })
        })
        .collect())
}

/// The udid `simctl list devices -j` gives for `device`: the only booted
/// simulator for `booted`, or the one with that udid or name.
pub(super) fn udid_of(device: &str, listed: &str) -> Result<String, String> {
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

/// An idb failure, with how to install idb when it isn't there.
pub(super) fn idb_failed(why: &str) -> String {
    let missing = why.starts_with("running idb:") || why.contains("idb_companion");
    if missing && !why.contains(INSTALL_IDB) {
        return format!("{why}\nidb touches the simulator; install it with: {INSTALL_IDB}");
    }
    why.to_owned()
}

/// idb's messages, as `proto/idb.proto` numbers their fields: only those
/// slate sends and reads. Fields left out are skipped when read.
mod idb {
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Point {
        #[prost(double, tag = "1")]
        pub x: f64,
        #[prost(double, tag = "2")]
        pub y: f64,
    }

    /// `HIDEvent.HIDDirection`.
    pub const DOWN: i32 = 0;
    pub const UP: i32 = 1;
    /// `HIDEvent.HIDButtonType.HOME`.
    pub const HOME: i32 = 1;

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct HidEvent {
        #[prost(oneof = "event::Event", tags = "1, 2, 3")]
        pub event: Option<event::Event>,
    }

    impl HidEvent {
        pub fn press(action: press_action::Action, direction: i32) -> Self {
            let action = Some(PressAction { action: Some(action) });
            Self { event: Some(event::Event::Press(Press { action, direction })) }
        }

        pub fn swipe(start: Point, end: Point, duration: f64) -> Self {
            let swipe = Swipe { start: Some(start), end: Some(end), delta: 0., duration };
            Self { event: Some(event::Event::Swipe(swipe)) }
        }

        pub fn delay(duration: f64) -> Self {
            Self { event: Some(event::Event::Delay(Delay { duration })) }
        }
    }

    pub mod event {
        #[derive(Clone, PartialEq, prost::Oneof)]
        pub enum Event {
            #[prost(message, tag = "1")]
            Press(super::Press),
            #[prost(message, tag = "2")]
            Swipe(super::Swipe),
            #[prost(message, tag = "3")]
            Delay(super::Delay),
        }
    }

    /// `HIDEvent.HIDPress`.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Press {
        #[prost(message, optional, tag = "1")]
        pub action: Option<PressAction>,
        #[prost(int32, tag = "2")]
        pub direction: i32,
    }

    /// `HIDEvent.HIDPressAction`.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct PressAction {
        #[prost(oneof = "press_action::Action", tags = "1, 2, 3")]
        pub action: Option<press_action::Action>,
    }

    pub mod press_action {
        #[derive(Clone, PartialEq, prost::Oneof)]
        pub enum Action {
            #[prost(message, tag = "1")]
            Touch(super::Touch),
            #[prost(message, tag = "2")]
            Button(super::Button),
            #[prost(message, tag = "3")]
            Key(super::Key),
        }
    }

    /// `HIDEvent.HIDTouch`.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Touch {
        #[prost(message, optional, tag = "1")]
        pub point: Option<Point>,
    }

    /// `HIDEvent.HIDButton`.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Button {
        #[prost(int32, tag = "1")]
        pub button: i32,
    }

    /// `HIDEvent.HIDKey`.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Key {
        #[prost(uint64, tag = "1")]
        pub keycode: u64,
    }

    /// `HIDEvent.HIDSwipe`, its times in seconds.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Swipe {
        #[prost(message, optional, tag = "1")]
        pub start: Option<Point>,
        #[prost(message, optional, tag = "2")]
        pub end: Option<Point>,
        #[prost(double, tag = "5")]
        pub delta: f64,
        #[prost(double, tag = "6")]
        pub duration: f64,
    }

    /// `HIDEvent.HIDDelay`, in seconds.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Delay {
        #[prost(double, tag = "1")]
        pub duration: f64,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct HidResponse {}

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct TargetDescriptionRequest {
        #[prost(bool, tag = "1")]
        pub fetch_diagnostics: bool,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct TargetDescriptionResponse {
        #[prost(message, optional, tag = "1")]
        pub target_description: Option<TargetDescription>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct TargetDescription {
        #[prost(string, tag = "1")]
        pub udid: String,
        #[prost(message, optional, tag = "3")]
        pub screen_dimensions: Option<ScreenDimensions>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ScreenDimensions {
        #[prost(uint64, tag = "4")]
        pub width_points: u64,
        #[prost(uint64, tag = "5")]
        pub height_points: u64,
    }

    /// The whole screen, flat (`LEGACY`), as `idb ui describe-all` asks.
    #[derive(Clone, PartialEq, prost::Message)]
    pub struct AccessibilityInfoRequest {
        #[prost(int32, tag = "3")]
        pub format: i32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct AccessibilityInfoResponse {
        #[prost(string, tag = "1")]
        pub json: String,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message;

    #[test]
    fn plays_each_gesture_as_idbs_own_client_does() {
        let presses = |events: &[idb::HidEvent]| -> Vec<String> {
            events
                .iter()
                .map(|event| match &event.event {
                    Some(idb::event::Event::Press(press)) => {
                        let action = press.action.as_ref().and_then(|action| action.action.as_ref());
                        let what = match action {
                            Some(idb::press_action::Action::Touch(touch)) => {
                                let point = touch.point.as_ref().unwrap();
                                format!("touch {} {}", point.x, point.y)
                            }
                            Some(idb::press_action::Action::Button(button)) => format!("button {}", button.button),
                            Some(idb::press_action::Action::Key(key)) => format!("key {}", key.keycode),
                            None => "nothing".into(),
                        };
                        format!("{what} {}", if press.direction == idb::DOWN { "down" } else { "up" })
                    }
                    Some(idb::event::Event::Swipe(swipe)) => {
                        let (start, end) = (swipe.start.as_ref().unwrap(), swipe.end.as_ref().unwrap());
                        format!("swipe {} {} {} {} {}s", start.x, start.y, end.x, end.y, swipe.duration)
                    }
                    Some(idb::event::Event::Delay(delay)) => format!("wait {}s", delay.duration),
                    None => "nothing".into(),
                })
                .collect()
        };
        let tap = Gesture::Tap { at: (10, 20), count: 2 };
        assert_eq!(
            presses(&tap.events()),
            ["touch 10 20 down", "touch 10 20 up", "wait 0.1s", "touch 10 20 down", "touch 10 20 up"]
        );
        let hold = Gesture::Hold { at: (5, 6), seconds: 0.8 };
        assert_eq!(presses(&hold.events()), ["touch 5 6 down", "wait 0.8s", "touch 5 6 up"]);
        let swipe = Gesture::Swipe { from: (5, 6), to: (5, 106), seconds: 0.3 };
        assert_eq!(presses(&swipe.events()), ["swipe 5 6 5 106 0.3s"]);
        assert_eq!(presses(&Gesture::Key(40).events()), ["key 40 down", "key 40 up"]);
        assert_eq!(presses(&Gesture::Home.events()), ["button 1 down", "button 1 up"]);
        assert_eq!(tap.seconds(), 0.1);
        assert_eq!(hold.seconds(), 0.8);
    }

    #[test]
    fn encodes_idbs_field_numbers() {
        // HIDEvent{press=1{action=1{touch=1{point=1{x=1: 1.0}}}, direction=2: UP}}, by hand.
        let event = idb::HidEvent::press(
            idb::press_action::Action::Touch(idb::Touch { point: Some(idb::Point { x: 1., y: 0. }) }),
            idb::UP,
        );
        let point = [0x09, 0, 0, 0, 0, 0, 0, 0xf0, 0x3f];
        let touch = [&[0x0a, point.len() as u8][..], &point].concat();
        let action = [&[0x0a, touch.len() as u8][..], &touch].concat();
        let press = [&[0x0a, action.len() as u8][..], &action, &[0x10, 0x01]].concat();
        let whole = [&[0x0a, press.len() as u8][..], &press].concat();
        assert_eq!(event.encode_to_vec(), whole);
        // TargetDescriptionResponse{target_description=1{screen_dimensions=3{width_points=4: 402, height_points=5: 874}}},
        // with fields slate doesn't read in between.
        let screen = [0x08, 0xb6, 0x09, 0x20, 0x92, 0x03, 0x28, 0xea, 0x06];
        let target = [&[0x12, 3, b'i', b'p', b'h', 0x1a, screen.len() as u8][..], &screen].concat();
        let response = [&[0x0a, target.len() as u8][..], &target].concat();
        let read = idb::TargetDescriptionResponse::decode(&response[..]).unwrap();
        let dimensions = read.target_description.unwrap().screen_dimensions.unwrap();
        assert_eq!((dimensions.width_points, dimensions.height_points), (402, 874));
    }

    #[test]
    fn idb_cli_plays_the_same_gestures() {
        let cli = |gesture: Gesture| -> Vec<String> {
            gesture.cli().into_iter().map(|(command, rest)| format!("{command} {}", rest.join(" "))).collect()
        };
        assert_eq!(cli(Gesture::Tap { at: (10, 20), count: 2 }), ["tap 10 20", "tap 10 20"]);
        assert_eq!(cli(Gesture::Hold { at: (5, 6), seconds: 0.8 }), ["tap --duration 0.8 5 6"]);
        assert_eq!(
            cli(Gesture::Swipe { from: (5, 6), to: (5, 106), seconds: 0.3 }),
            ["swipe --duration 0.3 5 6 5 106"]
        );
        assert_eq!(cli(Gesture::Key(40)), ["key 40"]);
        assert_eq!(cli(Gesture::Home), ["button HOME"]);
    }

    #[test]
    fn a_udid_skips_simctl() {
        assert!(is_udid("10C58C88-F29D-4B4B-9160-338B32728665"));
        assert!(is_udid("10c58c88-f29d-4b4b-9160-338b32728665"));
        assert!(!is_udid("booted"));
        assert!(!is_udid("iPhone 17"));
        assert!(!is_udid("10C58C88-F29D-4B4B-9160-338B3272866"));
    }

    #[test]
    fn reads_the_slate_a_socket_belongs_to() {
        assert_eq!(slate_pid("10C58C88-F29D-4B4B-9160-338B32728665-4242"), Some(4242));
        assert_eq!(slate_pid("10C58C88-F29D-4B4B-9160-338B32728665"), None);
        assert_eq!(slate_pid("notes-4242"), None, "only slate's own names");
    }

    #[test]
    fn finds_idbs_companion_socket() {
        let state = r#"[{"udid": "A", "is_local": true, "pid": 1, "path": "/tmp/idb/A_companion.sock"},
                        {"udid": "B", "host": "localhost", "port": 10882}]"#;
        assert_eq!(idb_socket(state, "A"), Some(PathBuf::from("/tmp/idb/A_companion.sock")));
        assert_eq!(idb_socket(state, "B"), None, "a companion on a port isn't used");
        assert_eq!(idb_socket(state, "C"), None);
        assert_eq!(idb_socket("not json", "A"), None);
    }

    #[test]
    fn a_connection_that_cant_be_made_never_sent_the_gesture() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let refused = Arc::new(AtomicU64::new(0));
        let socket = dir.path().join("gone.sock");
        assert!(runtime.block_on(connect(&socket, &refused)).is_err());
        assert_eq!(refused.load(Ordering::SeqCst), 1, "a socket nobody listens on is counted");

        // A companion that was there and went: the channel connects again
        // when asked, can't, and the gesture is never sent.
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let channel = runtime.block_on(connect(&socket, &refused)).unwrap();
        drop(listener);
        std::fs::remove_file(&socket).unwrap();
        let link = Link {
            runtime,
            channel,
            companion: Companion { socket: socket.clone(), ours: None },
            refused: refused.clone(),
        };
        let tap = Ask::Gesture(Gesture::Tap { at: (1, 2), count: 1 });
        let failed = link.ask(&tap).unwrap_err();
        assert!(matches!(failed, Failure::NotSent(_)), "{failed:?}");
    }

    #[test]
    fn says_which_route_it_takes() {
        let simulator = Simulator::cli("booted".into(), Box::new(crate::touch::fake::Idb::default()));
        assert_eq!(simulator.name(), "idb --udid booted");
        let simulator = Simulator::with("booted".into(), Box::new(crate::touch::fake::Idb::default()), Route::Untried);
        assert_eq!(simulator.name(), "idb_companion --udid booted");
    }
}
