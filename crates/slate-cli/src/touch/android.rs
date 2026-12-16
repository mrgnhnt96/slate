//! An Android phone or emulator's touches, in its physical pixels.
//!
//! A run starts one process on the device, slate's injector
//! (`crates/slate-cli/android/SlateInjector.java`), the first time it
//! touches, and sends it every tap, swipe and key over a socket: a touch
//! costs one round trip, not a new `input` process (and its Java VM) on the
//! device. When the injector can't start, the touches go through
//! `adb shell input` as before, and slate says so.
//!
//! The injector is listed with the other processes slate starts
//! ([`crate::procs`]): the `adb shell` that runs it, and the injector on
//! the device with a command that stops it and removes its port forward.
//! It exits on its own when the slate it serves goes, so a slate that's
//! killed leaves nothing running on the device either.

use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpStream};
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use slate::tree::Frame;

use super::{Element, Touch, Units};
use crate::connect::Tools;
use crate::procs;

/// Where the Android screen is read to: `uiautomator dump` writes a file,
/// and its own `/dev/tty` doesn't come back over `adb shell`.
pub(crate) const DUMP: &str = "/data/local/tmp/slate-ui.xml";

/// The injector, built from `android/SlateInjector.java` by
/// `scripts/build-injector.sh`.
const DEX: &[u8] = include_bytes!("../../android/slate-injector.dex");

/// The protocol version the injector answers `hello` with.
const VERSION: &str = "1";

/// How long the injector waits for slate to connect before it exits, in
/// milliseconds.
const WAIT_MS: u64 = 30_000;

/// How long the injector has to start and answer.
const START: Duration = Duration::from_secs(10);

/// How long an answer may take, beyond the gesture's own length.
const ANSWER: Duration = Duration::from_secs(10);

/// An Android device over `adb -s <serial>`, in physical pixels: its
/// touches through slate's injector, or `adb shell input` when it can't
/// start.
pub struct Android {
    serial: Option<String>,
    tools: Mutex<Box<dyn Tools + Send>>,
    route: Mutex<Route>,
}

/// How touches reach the device.
enum Route {
    /// The injector starts at the first touch.
    Untried,
    Injector(Injector),
    /// `adb shell input`: the injector didn't start, or went away.
    Input,
}

impl Android {
    /// A device whose touches go through slate's injector.
    pub fn new(serial: Option<String>, tools: Box<dyn Tools + Send>) -> Self {
        Self { serial, tools: Mutex::new(tools), route: Mutex::new(Route::Untried) }
    }

    /// A device whose touches go through `adb shell input` alone.
    #[cfg(test)]
    pub fn input_only(serial: Option<String>, tools: Box<dyn Tools + Send>) -> Self {
        Self { serial, tools: Mutex::new(tools), route: Mutex::new(Route::Input) }
    }

    /// `adb`'s arguments, `-s <serial>` first when there's one.
    fn adb(&self, args: &[&str]) -> Vec<String> {
        adb_args(&self.serial, args)
    }

    fn shell(&self, command: &[String]) -> Result<String, String> {
        let mut args = self.adb(&["shell"]);
        args.extend(command.iter().cloned());
        self.tools().run("adb", &args, &[])
    }

    fn tools(&self) -> std::sync::MutexGuard<'_, Box<dyn Tools + Send>> {
        self.tools.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn input(&self, words: &[String]) -> Result<(), String> {
        let mut command = vec!["input".to_owned()];
        command.extend(words.iter().cloned());
        self.shell(&command).map(drop)
    }

    /// Sends `line` to the injector, starting it the first time, and gives
    /// its answer; `None` when touches go through `adb shell input`, as
    /// they do from the first time the injector can't be reached.
    ///
    /// A gesture the injector may have played before it went away isn't
    /// played again, as a second tap can undo the first: that's an error.
    /// Only `idempotent` asks, such as the screen's size, are asked again
    /// another way.
    fn ask(&self, line: &str, takes: Duration, idempotent: bool) -> Option<Result<String, String>> {
        let mut route = self.route.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if matches!(*route, Route::Untried) {
            *route = match Injector::start(&self.serial, &mut **self.tools()) {
                Ok(injector) => Route::Injector(injector),
                Err(why) => {
                    self.warn(&format!("slate's injector didn't start ({why}); touches go through adb shell input"));
                    Route::Input
                }
            };
        }
        let Route::Injector(injector) = &mut *route else { return None };
        match injector.ask(line, takes + ANSWER) {
            Ok(Ok(answer)) => Some(Ok(answer)),
            Ok(Err(refused)) => Some(Err(format!("slate's injector: {refused}"))),
            Err(lost) => {
                let Route::Injector(injector) = std::mem::replace(&mut *route, Route::Input) else {
                    unreachable!("the route was the injector")
                };
                injector.close(&self.serial, &mut **self.tools());
                self.warn(&format!(
                    "slate's injector went away ({}); touches go through adb shell input from now on",
                    lost.why
                ));
                (lost.sent && !idempotent)
                    .then(|| Err(format!("slate's injector went away while playing `{line}`; it isn't played again")))
            }
        }
    }

    fn warn(&self, what: &str) {
        eprintln!("slate: {}: {what}", self.name());
    }
}

fn adb_args(serial: &Option<String>, args: &[&str]) -> Vec<String> {
    let mut all = Vec::new();
    if let Some(serial) = serial {
        all.extend(["-s".to_owned(), serial.clone()]);
    }
    all.extend(args.iter().map(|arg| (*arg).to_owned()));
    all
}

impl Drop for Android {
    fn drop(&mut self) {
        let route =
            std::mem::replace(self.route.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner()), Route::Untried);
        if let Route::Injector(injector) = route {
            let tools = self.tools.get_mut().unwrap_or_else(|poisoned| poisoned.into_inner());
            injector.close(&self.serial, &mut **tools);
        }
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
        if let Some(Ok(answer)) = self.ask("size", Duration::ZERO, true) {
            let size = answer.split_once(' ').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            return size.ok_or_else(|| format!("slate's injector gave the screen's size as {answer:?}"));
        }
        let displays = self.shell(&["dumpsys".into(), "window".into(), "displays".into()])?;
        current_size(&displays).ok_or_else(|| "dumpsys window displays didn't give the screen's size (cur=WxH)".into())
    }

    fn tap(&self, x: i32, y: i32, count: u32) -> Result<(), String> {
        let count = count.max(1);
        if let Some(answer) = self.ask(&format!("tap {x} {y} {count}"), Duration::ZERO, false) {
            return answer.map(drop);
        }
        // One shell for all the taps: a shell each would leave them too far
        // apart to count as a double tap.
        let tap = format!("input tap {x} {y}");
        self.shell(&[vec![tap; count as usize].join(" && ")]).map(drop)
    }

    fn swipe(&self, from: (i32, i32), to: (i32, i32), ms: u64) -> Result<(), String> {
        let [x1, y1, x2, y2] = [from.0, from.1, to.0, to.1];
        let line = format!("swipe {x1} {y1} {x2} {y2} {ms}");
        if let Some(answer) = self.ask(&line, Duration::from_millis(ms), false) {
            return answer.map(drop);
        }
        let mut command = vec!["swipe".to_owned()];
        command.extend([x1, y1, x2, y2].map(|n| n.to_string()));
        command.push(ms.to_string());
        self.input(&command)
    }

    fn key(&self, key: &str) -> Result<(), String> {
        if key.contains(char::is_whitespace) {
            return Err(format!("{key:?} isn't a key"));
        }
        if let Some(answer) = self.ask(&format!("key {key}"), Duration::ZERO, false) {
            return answer.map(drop);
        }
        self.input(&["keyevent".into(), key.into()])
    }

    fn back(&self) -> Result<(), String> {
        self.key("KEYCODE_BACK")
    }

    fn home(&self) -> Result<(), String> {
        self.key("KEYCODE_HOME")
    }

    fn elements(&self) -> Result<Vec<Element>, String> {
        let dump = format!("uiautomator dump {DUMP} > /dev/null && cat {DUMP}");
        let xml = self.shell(&[dump])?;
        if !xml.contains("<hierarchy") {
            return Err(format!("uiautomator dump didn't read the screen: {}", xml.trim()));
        }
        Ok(android_elements(&xml))
    }
}

/// The injector running on the device, and the socket to it.
struct Injector {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    /// The Mac's end of `adb forward`.
    port: u16,
    /// The `adb shell` that runs it.
    pid: u32,
    /// Its entry in slate's list of processes, for the device's side.
    listed: Option<String>,
    log: PathBuf,
}

/// Why the injector couldn't be reached, and whether the line went out
/// before it went away.
struct Lost {
    why: String,
    sent: bool,
}

impl Injector {
    /// Starts the injector on the device: pushes it when the device hasn't
    /// this build of it, runs it with `app_process`, forwards a port to
    /// its socket and waits for its `hello`.
    fn start(serial: &Option<String>, tools: &mut dyn Tools) -> Result<Self, String> {
        let dex = format!("/data/local/tmp/slate-injector-{}.dex", fingerprint(DEX));
        push(serial, tools, &dex)?;
        let name = socket_name();
        let log = std::env::temp_dir().join(format!("{name}.log"));
        let run = format!("CLASSPATH={dex} exec app_process / SlateInjector {name} {WAIT_MS}");
        let pid = tools.start("adb", &adb_args(serial, &["shell", &run]), &[], &log)?;
        let started = now();
        let port = match forward(serial, tools, &name) {
            Ok(port) => port,
            Err(why) => {
                tools.stop(pid);
                let _ = std::fs::remove_file(&log);
                return Err(why);
            }
        };
        let listed = procs::list(procs::New {
            pid: None,
            started,
            command: ["app_process", "/", "SlateInjector", &name].map(str::to_owned).to_vec(),
            device: serial.clone().map(|id| procs::Device { kind: procs::Kind::Android, id }),
            warm: None,
            stop: Some(stop_command(serial, port, &name)),
            by: Some("adb".into()),
            part_of: None,
        });
        match connect(port, &log) {
            Ok((reader, writer)) => Ok(Self { reader, writer, port, pid, listed, log }),
            Err(why) => {
                Self::undo(serial, tools, port, pid, listed, &log);
                Err(why)
            }
        }
    }

    /// Sends a line and reads its answer within `timeout`: `Ok(Ok(rest))`
    /// for `ok rest`, `Ok(Err(why))` for `err why`, and `Err` when the
    /// injector can't be reached.
    fn ask(&mut self, line: &str, timeout: Duration) -> Result<Result<String, String>, Lost> {
        let lost = |sent: bool| move |error: std::io::Error| Lost { why: error.to_string(), sent };
        self.reader.get_ref().set_read_timeout(Some(timeout)).map_err(lost(false))?;
        self.writer.write_all(format!("{line}\n").as_bytes()).map_err(lost(false))?;
        let mut answer = String::new();
        let read = self.reader.read_line(&mut answer).map_err(lost(true))?;
        if read == 0 {
            return Err(Lost { why: "it closed its socket".into(), sent: true });
        }
        Ok(read_answer(&answer))
    }

    /// Tells the injector to quit, and undoes the rest: the port forward,
    /// the `adb shell` and its entry in slate's list.
    fn close(mut self, serial: &Option<String>, tools: &mut dyn Tools) {
        let _ = self.ask("quit", Duration::from_secs(1));
        let _ = self.writer.shutdown(Shutdown::Both);
        Self::undo(serial, tools, self.port, self.pid, self.listed.take(), &self.log);
    }

    fn undo(
        serial: &Option<String>,
        tools: &mut dyn Tools,
        port: u16,
        pid: u32,
        listed: Option<String>,
        log: &PathBuf,
    ) {
        let _ = tools.run("adb", &adb_args(serial, &["forward", "--remove", &format!("tcp:{port}")]), &[]);
        tools.stop(pid);
        procs::unlist(listed);
        let _ = std::fs::remove_file(log);
    }
}

/// `ok rest` as `Ok(rest)`, `err why` as `Err(why)`.
fn read_answer(answer: &str) -> Result<String, String> {
    let answer = answer.trim_end();
    match answer.split_once(' ').unwrap_or((answer, "")) {
        ("ok", rest) => Ok(rest.to_owned()),
        ("err", why) => Err(why.to_owned()),
        _ => Err(format!("it answered {answer:?}")),
    }
}

/// Pushes the injector to `dex` on the device when it isn't there: to a
/// file of this slate's own, then renamed, so two slates pushing at once
/// never run half a file.
fn push(serial: &Option<String>, tools: &mut dyn Tools, dex: &str) -> Result<(), String> {
    let there = tools.run("adb", &adb_args(serial, &["shell", &format!("[ -f {dex} ] && echo there || true")]), &[])?;
    if there.trim() == "there" {
        return Ok(());
    }
    let mut local = tempfile::NamedTempFile::new().map_err(|error| format!("writing the injector: {error}"))?;
    local.write_all(DEX).map_err(|error| format!("writing the injector: {error}"))?;
    let partial = format!("{dex}.{}", std::process::id());
    let path = local.path().to_string_lossy().into_owned();
    tools.run("adb", &adb_args(serial, &["push", &path, &partial]), &[])?;
    tools.run("adb", &adb_args(serial, &["shell", &format!("mv -f {partial} {dex}")]), &[])?;
    Ok(())
}

/// `adb forward tcp:0 localabstract:<name>`, and the port it gave.
fn forward(serial: &Option<String>, tools: &mut dyn Tools, name: &str) -> Result<u16, String> {
    let forwarded =
        tools.run("adb", &adb_args(serial, &["forward", "tcp:0", &format!("localabstract:{name}")]), &[])?;
    forwarded.trim().parse().map_err(|_| format!("adb forward gave {:?}, not a port", forwarded.trim()))
}

/// Connects to the injector once it listens, and checks its `hello`. Until
/// it does, adb takes the connection and closes it.
fn connect(port: u16, log: &PathBuf) -> Result<(BufReader<TcpStream>, TcpStream), String> {
    let deadline = Instant::now() + START;
    let mut last = String::from("it never answered");
    while Instant::now() < deadline {
        match hello(port) {
            Ok(Ok(pair)) => return Ok(pair),
            Ok(Err(wrong)) => return Err(wrong),
            Err(why) => last = why,
        }
        let said = std::fs::read_to_string(log).unwrap_or_default();
        if said.contains("Exception") || said.contains("Error") || said.contains("not found") {
            return Err(said.lines().find(|line| !line.trim().is_empty()).unwrap_or(&said).trim().to_owned());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    Err(format!("it didn't answer within {}s: {last}", START.as_secs()))
}

/// One try at `hello`: `Err` to try again, `Ok(Err)` for an injector that
/// isn't this slate's.
#[allow(clippy::type_complexity, reason = "the two failures differ")]
fn hello(port: u16) -> Result<Result<(BufReader<TcpStream>, TcpStream), String>, String> {
    let stream = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(1))
        .map_err(|error| error.to_string())?;
    stream.set_nodelay(true).map_err(|error| error.to_string())?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).map_err(|error| error.to_string())?;
    let mut writer = stream.try_clone().map_err(|error| error.to_string())?;
    writer.write_all(b"hello\n").map_err(|error| error.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut answer = String::new();
    if reader.read_line(&mut answer).map_err(|error| error.to_string())? == 0 {
        return Err("it isn't listening yet".into());
    }
    Ok(match read_answer(&answer) {
        Ok(said) if said.split_whitespace().take(2).eq(["slate-injector", VERSION]) => Ok((reader, writer)),
        _ => Err(format!("the injector answered {:?}, not version {VERSION}", answer.trim())),
    })
}

/// A socket name no other run's injector has.
fn socket_name() -> String {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    format!("slate_injector_{}_{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed))
}

/// What stops the injector on the device and removes its forward, for
/// slate's list: it ends well when they're gone already.
fn stop_command(serial: &Option<String>, port: u16, name: &str) -> Vec<String> {
    let adb = match serial {
        Some(serial) => format!("adb -s {}", quoted(serial)),
        None => "adb".into(),
    };
    // `[S]` so pkill doesn't match the shell it runs in, whose command
    // holds the name too.
    let kill = quoted(&format!("pkill -f '[S]lateInjector {name}'"));
    let script = format!("{adb} forward --remove tcp:{port} 2>/dev/null; {adb} shell {kill} 2>/dev/null; true");
    vec!["sh".into(), "-c".into(), script]
}

/// `text` in single quotes for `sh`.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// A short name for a build of the injector: FNV-1a of its bytes.
fn fingerprint(bytes: &[u8]) -> String {
    let hash = bytes
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3));
    format!("{hash:016x}")[..12].to_owned()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// The labelled nodes of a `uiautomator dump`: each node's text, and its
/// content description, with its bounds (`[x1,y1][x2,y2]`) in pixels.
fn android_elements(xml: &str) -> Vec<Element> {
    let mut elements = Vec::new();
    for tag in xml.split("<node ").skip(1) {
        let tag = tag.split_once('>').map_or(tag, |(tag, _)| tag);
        let Some(frame) = attribute(tag, "bounds").as_deref().and_then(bounds) else {
            continue;
        };
        if frame.width <= 0. || frame.height <= 0. {
            continue;
        }
        let mut labels: Vec<String> = ["text", "content-desc"].iter().filter_map(|name| attribute(tag, name)).collect();
        labels.dedup();
        elements
            .extend(labels.into_iter().filter(|label| !label.trim().is_empty()).map(|label| Element { label, frame }));
    }
    elements
}

/// An attribute's value in a tag's text, its entities read.
fn attribute(tag: &str, name: &str) -> Option<String> {
    let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    let value = &tag[start..start + tag[start..].find('"')?];
    Some(unescape(value))
}

/// XML's entities, `&amp;` and `&#10;` and the rest, as their characters.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(end) = rest.find(';') else { break };
        let entity = &rest[1..end];
        let read = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .map(|hex| u32::from_str_radix(hex, 16))
                .or_else(|| entity.strip_prefix('#').map(str::parse))
                .and_then(Result::ok)
                .and_then(char::from_u32),
        };
        match read {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `[x1,y1][x2,y2]` as a frame.
fn bounds(text: &str) -> Option<Frame> {
    let numbers: Vec<f32> =
        text.split(['[', ']', ',']).filter(|part| !part.is_empty()).map(str::parse).collect::<Result<_, _>>().ok()?;
    let [x1, y1, x2, y2] = numbers[..] else { return None };
    Some(Frame { x: x1, y: y1, width: x2 - x1, height: y2 - y1 })
}

/// The `cur=1080x2340` size from `dumpsys window displays`: the screen as
/// it's turned now.
fn current_size(displays: &str) -> Option<(u32, u32)> {
    let size = displays.split_whitespace().find_map(|word| word.strip_prefix("cur="))?;
    let (width, height) = size.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::touch::fake::{Adb, DUMPED, android, calls, inputs};
    use std::net::TcpListener;
    use std::path::Path;
    use std::sync::Arc;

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
        assert_eq!(Android::input_only(None, Box::new(Adb::default())).name(), "adb");
    }

    #[test]
    fn reads_the_current_size_not_the_initial_one() {
        assert_eq!(current_size("init=1080x2340 cur=2340x1080 app=2340x1017"), Some((2340, 1080)));
        assert_eq!(current_size("Display: mDisplayId=0"), None);
    }

    #[test]
    fn reads_androids_screen_from_uiautomator() {
        let (android, adb) = android();
        let elements = android.elements().unwrap();
        let labels: Vec<&str> = elements.iter().map(|element| element.label.as_str()).collect();
        assert_eq!(
            labels,
            ["Allow <b>Example</b> to take pictures and record video?", "Deny", "ALLOW", "Don't ask again"],
            "entities read, empty and zero-sized nodes left out"
        );
        assert_eq!(elements[2].frame, Frame { x: 780., y: 1250., width: 195., height: 126. });
        assert_eq!(
            calls(&adb),
            [format!("adb -s emulator-5554 shell uiautomator dump {DUMP} > /dev/null && cat {DUMP}")]
        );
        assert_eq!(android_elements(DUMPED).len(), 4);
        assert_eq!(unescape("a &amp;&#65;&#x42; &nope; & b"), "a &AB &nope; & b");
        assert_eq!(bounds("[1,2][30,40]"), Some(Frame { x: 1., y: 2., width: 29., height: 38. }));
        assert_eq!(bounds("[1,2]"), None);
    }

    /// How the fake injector behaves.
    #[derive(Clone, Copy, PartialEq)]
    enum Injects {
        /// Like the real one: it answers every line.
        Well,
        /// It answers `hello`, then goes away at the next line, unanswered.
        Dies,
    }

    /// An injector on a local socket: it turns the first connection away
    /// unanswered, the way adb does before the injector listens, then
    /// answers the second. Gives its port and the lines it was sent.
    fn injector(injects: Injects) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let heard = lines.clone();
        std::thread::spawn(move || {
            drop(listener.accept().unwrap());
            let (stream, _) = listener.accept().unwrap();
            let mut writer = stream.try_clone().unwrap();
            for line in BufReader::new(stream).lines() {
                let line = line.unwrap();
                heard.lock().unwrap().push(line.clone());
                let answer = match line.split_whitespace().next() {
                    Some("hello") => "ok slate-injector 1 api 29",
                    _ if injects == Injects::Dies => return,
                    Some("size") => "ok 1080 1920",
                    Some("key") if line.contains("NOPE") => "err java.lang.IllegalArgumentException: no such key: NOPE",
                    _ => "ok",
                };
                writer.write_all(format!("{answer}\n").as_bytes()).unwrap();
                if line == "quit" {
                    return;
                }
            }
        });
        (port, lines)
    }

    /// An `adb` whose `forward` reaches the fake injector on `port`,
    /// recording each call, the processes it starts and those it stops.
    #[derive(Clone)]
    struct Phone {
        port: u16,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl Phone {
        fn new(port: u16) -> Self {
            Self { port, calls: Arc::default() }
        }

        fn calls(&self) -> Vec<String> {
            std::mem::take(&mut *self.calls.lock().unwrap())
        }
    }

    impl Tools for Phone {
        fn run(&mut self, program: &str, args: &[String], _: &[(String, String)]) -> Result<String, String> {
            self.calls.lock().unwrap().push(format!("{program} {}", args.join(" ")));
            if args.contains(&"tcp:0".to_owned()) {
                return Ok(format!("{}\n", self.port));
            }
            if args.contains(&"dumpsys".to_owned()) {
                return Ok("cur=1080x2340".into());
            }
            Ok(String::new())
        }
        fn start(&mut self, program: &str, args: &[String], _: &[(String, String)], _: &Path) -> Result<u32, String> {
            self.calls.lock().unwrap().push(format!("start {program} {}", args.join(" ")));
            Ok(4242)
        }
        fn stop(&mut self, pid: u32) {
            self.calls.lock().unwrap().push(format!("stop {pid}"));
        }
    }

    /// The calls with this run's names in them made the same each time.
    fn plain(calls: Vec<String>) -> Vec<String> {
        let dex = format!("/data/local/tmp/slate-injector-{}.dex", fingerprint(DEX));
        let name = format!("slate_injector_{}_", std::process::id());
        calls
            .into_iter()
            .map(|call| {
                let call = call.replace(&dex, "DEX").replace(&format!(".{}", std::process::id()), ".PID");
                let call = match call.find(&name) {
                    Some(at) => {
                        let end = call[at + name.len()..].find(' ').map_or(call.len(), |n| at + name.len() + n);
                        format!("{}SOCKET{}", &call[..at], &call[end..])
                    }
                    None => call,
                };
                match call.split_once("push ") {
                    Some((adb, rest)) => format!("{adb}push LOCAL {}", rest.split_once(' ').unwrap().1),
                    None => call,
                }
            })
            .collect()
    }

    #[test]
    fn plays_every_touch_through_one_injector() {
        let (port, lines) = injector(Injects::Well);
        let phone = Phone::new(port);
        let android = Android::new(Some("emulator-5554".into()), Box::new(phone.clone()));
        assert_eq!(android.screen().unwrap(), (1080, 1920), "the injector's size, not dumpsys's");
        android.tap(10, 20, 2).unwrap();
        android.swipe((5, 6), (50, 60), 800).unwrap();
        android.back().unwrap();
        android.home().unwrap();
        let refused = android.key("NOPE").unwrap_err();
        assert_eq!(refused, "slate's injector: java.lang.IllegalArgumentException: no such key: NOPE");
        assert!(android.key("TWO WORDS").is_err(), "a line holds one key");
        assert_eq!(
            plain(phone.calls()),
            [
                "adb -s emulator-5554 shell [ -f DEX ] && echo there || true",
                "adb -s emulator-5554 push LOCAL DEX.PID",
                "adb -s emulator-5554 shell mv -f DEX.PID DEX",
                "start adb -s emulator-5554 shell CLASSPATH=DEX exec app_process / SlateInjector SOCKET 30000",
                "adb -s emulator-5554 forward tcp:0 localabstract:SOCKET",
            ],
            "started once, and no adb a touch"
        );
        let listed = procs::Registry::open().unwrap().all().unwrap();
        let entry = listed
            .iter()
            .find(|entry| entry.stop.as_ref().is_some_and(|stop| stop[2].contains(&format!("tcp:{port}"))));
        let entry = entry.expect("the injector on the device is listed");
        assert_eq!(entry.pid, None, "it runs on the device");
        assert_eq!(entry.device, Some(procs::Device { kind: procs::Kind::Android, id: "emulator-5554".into() }));

        drop(android);
        assert_eq!(
            phone.calls(),
            [format!("adb -s emulator-5554 forward --remove tcp:{port}"), "stop 4242".into()],
            "the forward removed and adb shell stopped"
        );
        let listed = procs::Registry::open().unwrap().all().unwrap();
        assert!(!listed.iter().any(|left| left.id == entry.id), "unlisted once it's stopped");
        assert_eq!(
            *lines.lock().unwrap(),
            [
                "hello",
                "size",
                "tap 10 20 2",
                "swipe 5 6 50 60 800",
                "key KEYCODE_BACK",
                "key KEYCODE_HOME",
                "key NOPE",
                "quit"
            ]
        );
    }

    #[test]
    fn touches_through_adb_input_when_the_injector_cant_start() {
        let adb = Adb::default();
        let android = Android::new(Some("emulator-5554".into()), Box::new(adb.clone()));
        android.tap(10, 20, 1).unwrap();
        android.tap(30, 40, 1).unwrap();
        assert_eq!(inputs(&adb), ["input tap 10 20", "input tap 30 40"], "it tried the injector once");
        assert!(matches!(*android.route.lock().unwrap(), Route::Input));
    }

    #[test]
    fn a_tap_isnt_played_again_when_the_injector_goes_away() {
        let (port, _) = injector(Injects::Dies);
        let phone = Phone::new(port);
        let android = Android::new(Some("emulator-5554".into()), Box::new(phone.clone()));
        let lost = android.tap(10, 20, 1).unwrap_err();
        assert!(lost.contains("went away while playing `tap 10 20 1`; it isn't played again"), "{lost}");
        let after = phone.calls();
        assert!(after.contains(&format!("adb -s emulator-5554 forward --remove tcp:{port}")), "{after:?}");
        assert!(after.contains(&"stop 4242".to_owned()), "{after:?}");
        android.tap(30, 40, 1).unwrap();
        assert_eq!(android.screen().unwrap(), (1080, 2340));
        assert_eq!(
            phone.calls(),
            ["adb -s emulator-5554 shell input tap 30 40", "adb -s emulator-5554 shell dumpsys window displays"],
            "adb shell input from then on"
        );
    }

    #[test]
    fn its_stop_command_is_safe_when_its_gone() {
        assert_eq!(
            stop_command(&Some("emulator-5554".into()), 6000, "slate_injector_1_0"),
            [
                "sh",
                "-c",
                "adb -s 'emulator-5554' forward --remove tcp:6000 2>/dev/null; \
                 adb -s 'emulator-5554' shell 'pkill -f '\\''[S]lateInjector slate_injector_1_0'\\''' 2>/dev/null; true"
            ]
        );
        assert_eq!(read_answer("ok 1080 1920\n"), Ok("1080 1920".into()));
        assert_eq!(read_answer("ok\n"), Ok(String::new()));
        assert_eq!(read_answer("err no such key\n"), Err("no such key".into()));
        assert_eq!(read_answer("huh"), Err("it answered \"huh\"".into()));
        assert!(DEX.starts_with(b"dex\n"), "a dex file");
        assert_eq!(fingerprint(b"").len(), 12);
    }
}
