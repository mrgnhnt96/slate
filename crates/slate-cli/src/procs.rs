//! Every process slate starts for the OS's touches, kept in a list so none
//! is ever left behind: the tools it runs (`adb`, `idb`), what they leave
//! running for it (the `idb_companion` idb starts for a simulator) and
//! later what runs on the device itself.
//!
//! The list is `$SLATE_HOME/procs.json` (`~/.slate/procs.json`), behind an
//! OS lock on `procs.lock`, so runs side by side share it. Each entry says
//! the process's id and when it started (a pid the system gives to another
//! process later is never stopped), what it runs, for which device, which
//! `slate` started it and whether it's kept warm between runs. A process
//! that runs on the device has a command that stops it.
//!
//! - A tool is started in a process group of its own, its input from
//!   `/dev/null` and its output to files, never slate's: what the tool
//!   leaves running can't hold a `slate … | tail` pipeline open, and a
//!   Ctrl-C reaches slate, which stops it.
//! - A run's processes stop when the run ends, on Ctrl-C or SIGTERM and
//!   when it panics: SIGTERM to the process group, then SIGKILL after
//!   [`GRACE`].
//! - Every `slate` command starts by stopping what a `slate` that's gone
//!   left behind (a `kill -9`, a crash, a restart), and kept-warm processes
//!   idle past their timeout or whose device is gone ([`reap`]).
//! - `slate procs` lists them, and `slate procs --clean` stops them all.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::connect::Tools;

/// How long a kept-warm process may go unused before it's stopped.
pub const IDLE: Duration = Duration::from_secs(10 * 60);

/// How long a process has after SIGTERM before it gets SIGKILL.
pub const GRACE: Duration = Duration::from_secs(2);

/// How far apart two readings of one process's start may be, in seconds:
/// `ps` gives whole seconds.
const SLACK: u64 = 2;

/// How long a stop command (such as `idb disconnect`) may take.
const STOP_TIMEOUT: Duration = Duration::from_secs(10);

/// Where idb keeps the companions it started: a JSON list of
/// `{"udid", "pid", "path"}`.
const IDB_STATE: &str = "/tmp/idb/state";

/// What idb says when the companion its state names is gone.
const IDB_STALE: &str = "Failed to connect to companion";

/// The kind of device a process is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Android,
    Simulator,
    Iphone,
}

/// The device a process is for.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Device {
    pub kind: Kind,
    /// Its adb serial or udid.
    pub id: String,
}

impl std::fmt::Display for Device {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self.kind {
            Kind::Android => "android",
            Kind::Simulator => "simulator",
            Kind::Iphone => "iphone",
        };
        write!(f, "{kind} {}", self.id)
    }
}

/// A process slate started, as `procs.json` keeps it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    /// Its process id on this computer; none for one that runs on the
    /// device, which only `stop` stops.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// When it started, in seconds since 1970.
    pub started: u64,
    /// What it runs.
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<Device>,
    /// The `slate` that started it.
    pub owner: u32,
    /// A time the owner was running, so a pid given to another process
    /// since isn't taken for it.
    pub owner_since: u64,
    /// Kept warm between runs: how many seconds it may go unused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm: Option<u64>,
    /// When it was last used, for `warm`.
    #[serde(default)]
    pub used: u64,
    /// A command that stops it, run after its process is stopped: what
    /// runs on the device, or a tool's own record of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Vec<String>>,
    /// The tool that started it for slate, such as `idb`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The entry of the process it runs for, such as the iPhone's worker
    /// for the WebDriverAgent it runs: it stops when that one stops, or is
    /// found gone, and isn't judged by its own slate or idle time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part_of: Option<String>,
}

impl Entry {
    /// Whether `process` is this entry's process: the same pid, started at
    /// the same time, running the same program.
    fn is(&self, process: &Running) -> bool {
        let program = self.command.first().map(|program| Path::new(program).file_name().unwrap_or_default());
        let program = program.map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        Some(process.pid) == self.pid
            && process.started.abs_diff(self.started) <= SLACK
            && process.command.contains(&program)
    }

    /// Its process, when it's still running.
    fn running<'a>(&self, table: &'a [Running]) -> Option<&'a Running> {
        table.iter().find(|process| self.is(process))
    }

    /// Whether the `slate` that started it is still running.
    fn owner_running(&self, table: &[Running]) -> bool {
        if self.owner == std::process::id() {
            return true;
        }
        table.iter().any(|process| process.pid == self.owner && process.started <= self.owner_since + SLACK)
    }

    fn mine(&self) -> bool {
        self.owner == std::process::id() && self.owner_since == me().1
    }

    /// Its command, short enough for a line.
    pub fn line(&self) -> String {
        let mut line = self.command.join(" ");
        if line.chars().count() > 90 {
            line = line.chars().take(89).collect::<String>() + "…";
        }
        line
    }
}

/// A running process, as `ps` gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct Running {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    /// When it started, in seconds since 1970.
    pub started: u64,
    pub command: String,
}

/// The computer's processes and devices, so tests can stand in for them.
pub trait Host {
    /// Seconds since 1970.
    fn now(&self) -> u64;
    /// Every process running.
    fn running(&mut self) -> Vec<Running>;
    /// SIGTERM, or SIGKILL when `kill`, to `pid`'s process group when
    /// `group`, else to `pid` alone.
    fn signal(&mut self, pid: u32, group: bool, kill: bool);
    /// Runs a stop command to its end.
    fn run(&mut self, command: &[String]) -> Result<(), String>;
    /// Whether a device is still there; `None` when it can't tell.
    fn present(&mut self, device: &Device) -> Option<bool>;
    fn wait(&mut self, time: Duration);
}

/// The real computer.
pub struct System;

impl Host for System {
    fn now(&self) -> u64 {
        now()
    }

    fn running(&mut self) -> Vec<Running> {
        ps(&["-axo", "pid=,ppid=,pgid=,etime=,command="])
    }

    fn signal(&mut self, pid: u32, group: bool, kill: bool) {
        let signal = if kill { "-KILL" } else { "-TERM" };
        let target = if group { format!("-{pid}") } else { pid.to_string() };
        let _ = Command::new("kill").args([signal, "--", &target]).stderr(Stdio::null()).status();
    }

    fn run(&mut self, command: &[String]) -> Result<(), String> {
        let (program, args) = command.split_first().ok_or("an empty stop command")?;
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("running {program}: {error}"))?;
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => return Err(format!("{} failed ({status})", command.join(" "))),
                Ok(None) if start.elapsed() < STOP_TIMEOUT => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{} took over {}s", command.join(" "), STOP_TIMEOUT.as_secs()));
                }
            }
        }
    }

    fn present(&mut self, device: &Device) -> Option<bool> {
        let run = |program: &str, args: &[&str]| {
            let output = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
            output.status.success().then(|| String::from_utf8_lossy(&output.stdout).into_owned())
        };
        match device.kind {
            Kind::Simulator => Some(run("xcrun", &["simctl", "list", "devices", "booted"])?.contains(&device.id)),
            Kind::Android => {
                let listed = run("adb", &["devices"])?;
                Some(listed.lines().any(|line| line.split_whitespace().next() == Some(device.id.as_str())))
            }
            Kind::Iphone => None,
        }
    }

    fn wait(&mut self, time: Duration) {
        std::thread::sleep(time);
    }
}

/// `ps` with `pid=,ppid=,pgid=,etime=,command=` columns, read.
fn ps(args: &[&str]) -> Vec<Running> {
    let Ok(output) = Command::new("ps").args(args).stdin(Stdio::null()).stderr(Stdio::null()).output() else {
        return Vec::new();
    };
    let now = now();
    String::from_utf8_lossy(&output.stdout).lines().filter_map(|line| read_ps(line, now)).collect()
}

/// A `ps` line of pid, ppid, pgid, elapsed time and command.
fn read_ps(line: &str, now: u64) -> Option<Running> {
    let mut words = line.split_whitespace();
    let pid = words.next()?.parse().ok()?;
    let ppid = words.next()?.parse().ok()?;
    let pgid = words.next()?.parse().ok()?;
    let elapsed = elapsed(words.next()?)?;
    let command = words.collect::<Vec<_>>().join(" ");
    Some(Running { pid, ppid, pgid, started: now.saturating_sub(elapsed), command })
}

/// `ps`'s elapsed time, `[[dd-]hh:]mm:ss`, in seconds.
fn elapsed(text: &str) -> Option<u64> {
    let (days, rest) = match text.split_once('-') {
        Some((days, rest)) => (days.parse::<u64>().ok()?, rest),
        None => (0, text),
    };
    let parts: Vec<u64> = rest.split(':').map(str::parse).collect::<Result<_, _>>().ok()?;
    let seconds = match parts[..] {
        [minutes, seconds] => minutes * 60 + seconds,
        [hours, minutes, seconds] => hours * 3600 + minutes * 60 + seconds,
        _ => return None,
    };
    Some(days * 86_400 + seconds)
}

/// The processes whose environment has `name`, and its value in each, as
/// `ps axeww` gives them. macOS shows no environment for Apple's own
/// programs, only for the user's (such as the apps slate launches).
pub fn marked(name: &str) -> Vec<(u32, String)> {
    let Ok(output) =
        Command::new("ps").args(["axeww", "-o", "pid=,command="]).stdin(Stdio::null()).stderr(Stdio::null()).output()
    else {
        return Vec::new();
    };
    marked_in(&String::from_utf8_lossy(&output.stdout), name)
}

/// `ps axeww -o pid=,command=` lines whose words have `name=`.
fn marked_in(text: &str, name: &str) -> Vec<(u32, String)> {
    let prefix = format!("{name}=");
    text.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let pid = words.next()?.parse().ok()?;
            let value = words.find_map(|word| word.strip_prefix(&prefix))?;
            Some((pid, value.to_owned()))
        })
        .collect()
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// This `slate`'s pid, and a time it was running.
fn me() -> (u32, u64) {
    static SINCE: OnceLock<u64> = OnceLock::new();
    (std::process::id(), *SINCE.get_or_init(now))
}

/// `procs.json` and its lock, in a folder.
#[derive(Clone, Debug)]
pub struct Registry {
    dir: PathBuf,
}

impl Registry {
    /// The one in `$SLATE_HOME`, or `~/.slate`.
    pub fn open() -> Result<Self, String> {
        // Tests that start real processes never touch the user's list.
        if cfg!(test) {
            return Ok(Self { dir: std::env::temp_dir().join(format!("slate-procs-test-{}", std::process::id())) });
        }
        Ok(Self { dir: crate::launch::home()? })
    }

    #[cfg(test)]
    pub fn at(dir: &Path) -> Self {
        Self { dir: dir.to_owned() }
    }

    fn file(&self) -> PathBuf {
        self.dir.join("procs.json")
    }

    /// Whether anything was ever listed.
    fn exists(&self) -> bool {
        self.file().exists()
    }

    /// Reads the list under its lock, lets `change` change it and saves it
    /// when it did.
    pub fn change<T>(&self, change: impl FnOnce(&mut Vec<Entry>) -> T) -> Result<T, String> {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(|error| format!("making {}: {error}", self.dir.display()))?;
        let lock_path = self.dir.join("procs.lock");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&lock_path)
            .map_err(|error| format!("opening {}: {error}", lock_path.display()))?;
        lock.lock().map_err(|error| format!("locking {}: {error}", lock_path.display()))?;
        let file = self.file();
        let mut entries: Vec<Entry> = match std::fs::read_to_string(&file) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|error| {
                eprintln!("slate: {} doesn't read ({error}); starting it afresh", file.display());
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        let before = entries.clone();
        let out = change(&mut entries);
        if entries != before {
            let partial = self.dir.join("procs.json.partial");
            let text = serde_json::to_string_pretty(&entries).map_err(|error| error.to_string())?;
            let mut saved = std::fs::OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .mode(0o600)
                .open(&partial)
                .map_err(|error| format!("writing {}: {error}", partial.display()))?;
            saved.write_all(text.as_bytes()).map_err(|error| format!("writing {}: {error}", partial.display()))?;
            std::fs::rename(&partial, &file).map_err(|error| format!("writing {}: {error}", file.display()))?;
        }
        Ok(out)
    }

    pub fn all(&self) -> Result<Vec<Entry>, String> {
        if !self.exists() {
            return Ok(Vec::new());
        }
        self.change(|entries| entries.clone())
    }

    fn add(&self, entry: Entry) -> Result<(), String> {
        self.change(|entries| entries.push(entry))
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        self.change(|entries| entries.retain(|entry| entry.id != id))
    }

    /// Takes out the entries `take` picks, and those part of them, to stop
    /// them.
    fn take(&self, mut take: impl FnMut(&Entry) -> bool) -> Result<Vec<Entry>, String> {
        if !self.exists() {
            return Ok(Vec::new());
        }
        self.change(|entries| {
            let (mut taken, kept): (Vec<Entry>, Vec<Entry>) =
                std::mem::take(entries).into_iter().partition(|entry| take(entry));
            let ids: HashSet<&str> = taken.iter().map(|entry| entry.id.as_str()).collect();
            let (parts, kept): (Vec<Entry>, Vec<Entry>) =
                kept.into_iter().partition(|entry| entry.part_of.as_deref().is_some_and(|id| ids.contains(id)));
            taken.extend(parts);
            *entries = kept;
            taken
        })
    }

    /// Marks a kept-warm entry used now.
    pub fn used(&self, id: &str) -> Result<(), String> {
        let now = now();
        self.change(|entries| entries.iter_mut().filter(|entry| entry.id == id).for_each(|entry| entry.used = now))
    }
}

/// A new entry's id: unique among the entries, as it's this `slate`'s pid,
/// the time and a count.
fn new_id() -> String {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.subsec_nanos());
    format!("{}-{:x}{nanos:08x}-{}", std::process::id(), now(), COUNT.fetch_add(1, Ordering::Relaxed))
}

/// What a newly started process is, to list it.
pub struct New {
    pub pid: Option<u32>,
    pub started: u64,
    pub command: Vec<String>,
    pub device: Option<Device>,
    pub warm: Option<Duration>,
    pub stop: Option<Vec<String>>,
    pub by: Option<String>,
    pub part_of: Option<String>,
}

impl New {
    fn entry(self) -> Entry {
        let (owner, owner_since) = me();
        Entry {
            id: new_id(),
            pid: self.pid,
            started: self.started,
            command: self.command,
            device: self.device,
            owner,
            owner_since,
            warm: self.warm.map(|idle| idle.as_secs()),
            used: now(),
            stop: self.stop,
            by: self.by,
            part_of: self.part_of,
        }
    }
}

/// Held while a process is started and listed, so a Ctrl-C in between
/// waits for it to be listed and stops it.
static SPAWNING: Mutex<()> = Mutex::new(());

/// Whether this `slate` listed anything, so it has something to stop.
static LISTED: AtomicBool = AtomicBool::new(false);

/// The list in `$SLATE_HOME`; `None`, said once, when there's none.
fn registry() -> Option<Registry> {
    static WARNED: Once = Once::new();
    match Registry::open() {
        Ok(registry) => Some(registry),
        Err(why) => {
            WARNED.call_once(|| eprintln!("slate: can't list the processes it starts ({why})"));
            None
        }
    }
}

/// Lists a process this `slate` started, and gives its entry's id.
pub fn list(new: New) -> Option<String> {
    let registry = registry()?;
    let entry = new.entry();
    let id = entry.id.clone();
    catch_signals();
    match registry.add(entry) {
        Ok(()) => {
            LISTED.store(true, Ordering::SeqCst);
            Some(id)
        }
        Err(why) => {
            eprintln!("slate: can't list a process it started ({why})");
            None
        }
    }
}

/// Lists a process another listed one started and runs, part of it
/// (`new.part_of`), unless it's listed already: each `slate` that reaches a
/// kept-warm process says what it runs, and the first lists it.
pub fn list_part(new: New) {
    let Some(registry) = registry() else { return };
    let entry = new.entry();
    let listed = registry.change(|entries| {
        let known =
            entries.iter().any(|known| known.pid == entry.pid && known.started.abs_diff(entry.started) <= SLACK);
        if !known {
            entries.push(entry);
        }
        known
    });
    match listed {
        Ok(true) => {}
        Ok(false) => {
            catch_signals();
            LISTED.store(true, Ordering::SeqCst);
        }
        Err(why) => eprintln!("slate: can't list a process it started ({why})"),
    }
}

/// Takes a process this `slate` listed off the list, once it has stopped.
pub fn unlist(id: Option<String>) {
    if let (Some(id), Some(registry)) = (id, registry()) {
        let _ = registry.remove(&id);
    }
}

/// The kept-warm processes listed for `device` that run `script`, newest
/// first, whether or not they still run.
pub fn warm(device: &Device, script: &str) -> Vec<Entry> {
    let Some(entries) = registry().and_then(|registry| registry.all().ok()) else { return Vec::new() };
    let mut warm: Vec<Entry> = entries
        .into_iter()
        .filter(|entry| {
            entry.warm.is_some()
                && entry.device.as_ref() == Some(device)
                && entry.command.iter().any(|word| word.ends_with(script))
        })
        .collect();
    warm.sort_by_key(|entry| std::cmp::Reverse(entry.started));
    warm
}

/// Marks a listed kept-warm process used now, so it isn't stopped as idle.
pub fn used(id: &str) {
    if let Some(registry) = registry()
        && let Err(why) = registry.used(id)
    {
        eprintln!("slate: marking a kept-warm process used: {why}");
    }
}

/// Stops a listed process, kept warm or not, and takes it off the list.
pub fn retire(id: &str) {
    let Some(registry) = registry() else { return };
    match registry.take(|entry| entry.id == id) {
        Ok(taken) => drop(stop(&taken, &mut System)),
        Err(why) => eprintln!("slate: stopping a process it started: {why}"),
    }
}

/// Runs a tool to its end and gives its output, listed while it runs: in a
/// process group of its own, its input `/dev/null` and its output to
/// files, so what it leaves running holds nothing of slate's.
pub fn run(program: &str, args: &[String], env: &[(String, String)], device: Option<Device>) -> Result<String, String> {
    use std::os::unix::process::CommandExt;
    let files = || -> std::io::Result<(File, File)> { Ok((tempfile::tempfile()?, tempfile::tempfile()?)) };
    let (mut out, mut err) = files().map_err(|error| format!("running {program}: {error}"))?;
    let (mut child, id) = {
        let _spawning = SPAWNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let child = Command::new(program)
            .args(args)
            .envs(env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stdout(out.try_clone().map_err(|error| format!("running {program}: {error}"))?)
            .stderr(err.try_clone().map_err(|error| format!("running {program}: {error}"))?)
            .process_group(0)
            .spawn()
            .map_err(|error| format!("running {program}: {error}"))?;
        let mut command = vec![program.to_owned()];
        command.extend(args.iter().cloned());
        let id = list(New {
            pid: Some(child.id()),
            started: now(),
            command,
            device,
            warm: None,
            stop: None,
            by: None,
            part_of: None,
        });
        (child, id)
    };
    let status = child.wait();
    unlist(id);
    let status = status.map_err(|error| format!("running {program}: {error}"))?;
    let read = |file: &mut File| {
        let mut text = Vec::new();
        let _ = file.rewind().and_then(|()| file.read_to_end(&mut text));
        String::from_utf8_lossy(&text).into_owned()
    };
    let stdout = read(&mut out);
    if !status.success() {
        let stderr = read(&mut err);
        return Err(format!("{program} {} failed ({status}): {}", args.join(" "), stderr.trim()));
    }
    Ok(stdout)
}

/// Starts a tool that keeps running, listed, its output going to `log`,
/// and gives its pid.
pub fn start(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    log: &Path,
    device: Option<Device>,
    warm: Option<Duration>,
) -> Result<u32, String> {
    use std::os::unix::process::CommandExt;
    let out = File::create(log).map_err(|error| format!("making {}: {error}", log.display()))?;
    let err = out.try_clone().map_err(|error| error.to_string())?;
    let _spawning = SPAWNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let child = Command::new(program)
        .args(args)
        .envs(env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err)
        .process_group(0)
        .spawn()
        .map_err(|error| format!("launching {program}: {error}"))?;
    let mut command = vec![program.to_owned()];
    command.extend(args.iter().cloned());
    list(New { pid: Some(child.id()), started: now(), command, device, warm, stop: None, by: None, part_of: None });
    Ok(child.id())
}

/// What became of a process slate stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It ended on SIGTERM.
    Stopped,
    /// It was still there after [`GRACE`] and got SIGKILL.
    Killed,
    /// It had ended already, or the pid is another process's now.
    Gone,
    /// It runs on the device: its stop command ran.
    Device,
}

/// Stops each entry's process: SIGTERM to its process group (to it alone
/// when it leads none), SIGKILL to what's left after [`GRACE`], then each
/// one's stop command.
pub fn stop(entries: &[Entry], host: &mut dyn Host) -> Vec<(Entry, Outcome)> {
    if entries.is_empty() {
        return Vec::new();
    }
    let table = host.running();
    let mut left: Vec<(usize, Running)> = Vec::new();
    let mut outcomes: Vec<Outcome> =
        entries.iter().map(|entry| if entry.pid.is_some() { Outcome::Gone } else { Outcome::Device }).collect();
    for (index, entry) in entries.iter().enumerate() {
        if let Some(process) = entry.running(&table) {
            host.signal(process.pid, process.pgid == process.pid, false);
            outcomes[index] = Outcome::Stopped;
            left.push((index, process.clone()));
        }
    }
    let start = Instant::now();
    while !left.is_empty() && start.elapsed() < GRACE {
        host.wait(Duration::from_millis(50));
        let table = host.running();
        left.retain(|(index, _)| entries[*index].running(&table).is_some());
    }
    for (index, process) in left {
        host.signal(process.pid, process.pgid == process.pid, true);
        outcomes[index] = Outcome::Killed;
    }
    for entry in entries {
        if let Some(command) = &entry.stop
            && let Err(why) = host.run(command)
        {
            eprintln!("slate: stopping {}: {why}", entry.line());
        }
    }
    entries.iter().cloned().zip(outcomes).collect()
}

/// Why a listed process should stop now, or `None` to leave it.
fn why_stop(
    entry: &Entry,
    table: &[Running],
    now: u64,
    present: &mut dyn FnMut(&Device) -> Option<bool>,
) -> Option<String> {
    if entry.pid.is_some() && entry.running(table).is_none() {
        return Some("it had ended".into());
    }
    if entry.part_of.is_some() {
        return None;
    }
    match entry.warm {
        Some(idle) => {
            let unused = now.saturating_sub(entry.used);
            if unused > idle {
                return Some(format!("unused for {}", age(unused)));
            }
            let device = entry.device.as_ref()?;
            (present(device) == Some(false)).then(|| format!("{device} is gone"))
        }
        None => {
            (!entry.owner_running(table)).then(|| format!("the slate that started it (pid {}) is gone", entry.owner))
        }
    }
}

/// Stops what should stop now: processes whose `slate` is gone and that
/// aren't kept warm, and kept-warm ones idle too long or whose device is
/// gone. Gives a line for each it stopped.
pub fn reap(registry: &Registry, host: &mut dyn Host) -> Result<Vec<String>, String> {
    if !registry.exists() {
        return Ok(Vec::new());
    }
    let table = host.running();
    let now = host.now();
    let mut seen: HashMap<Device, Option<bool>> = HashMap::new();
    let mut whys: HashMap<String, String> = HashMap::new();
    let doomed = registry.change(|entries| {
        let mut present = |device: &Device| *seen.entry(device.clone()).or_insert_with(|| host.present(device));
        let (mut doomed, kept): (Vec<Entry>, Vec<Entry>) = std::mem::take(entries).into_iter().partition(|entry| {
            let why = why_stop(entry, &table, now, &mut present);
            why.map(|why| whys.insert(entry.id.clone(), why)).is_some()
        });
        // A part goes with what it's part of, stopped now or gone already.
        let ids: HashSet<String> = kept.iter().map(|entry| entry.id.clone()).collect();
        let (parts, kept): (Vec<Entry>, Vec<Entry>) = kept
            .into_iter()
            .partition(|entry| entry.part_of.as_ref().is_some_and(|id| !ids.contains(id) || whys.contains_key(id)));
        for part in &parts {
            whys.insert(part.id.clone(), "what it runs for has stopped".into());
        }
        doomed.extend(parts);
        *entries = kept;
        doomed
    })?;
    Ok(stop(&doomed, host)
        .into_iter()
        .filter(|(_, outcome)| *outcome != Outcome::Gone)
        .map(|(entry, outcome)| {
            let why = whys.get(&entry.id).map_or("", String::as_str);
            format!("{} {}: {why}", said(outcome), describe(&entry))
        })
        .collect())
}

fn said(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Stopped | Outcome::Device => "stopped",
        Outcome::Killed => "killed",
        Outcome::Gone => "forgot",
    }
}

fn describe(entry: &Entry) -> String {
    match entry.pid {
        Some(pid) => format!("{} (pid {pid})", entry.line()),
        None => entry.line(),
    }
}

/// Stops the processes this `slate` started, but those kept warm.
pub fn finish() {
    if !LISTED.load(Ordering::SeqCst) {
        return;
    }
    let Some(registry) = registry() else { return };
    match registry.take(|entry| entry.mine() && entry.warm.is_none() && entry.part_of.is_none()) {
        Ok(mine) => drop(stop(&mine, &mut System)),
        Err(why) => eprintln!("slate: stopping the processes it started: {why}"),
    }
}

/// Stops this `slate`'s processes on Ctrl-C, SIGTERM or SIGHUP, then exits
/// the way the signal would have.
fn catch_signals() {
    static CAUGHT: Once = Once::new();
    CAUGHT.call_once(|| {
        use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
        let Ok(mut signals) = signal_hook::iterator::Signals::new([SIGINT, SIGTERM, SIGHUP]) else {
            return;
        };
        std::thread::spawn(move || {
            if let Some(signal) = signals.forever().next() {
                let _spawning = SPAWNING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                finish();
                std::process::exit(128 + signal);
            }
        });
    });
}

/// A `slate` command's span: it starts by stopping what other `slate`s
/// left behind ([`reap`]), and stops its own processes when it ends,
/// panics included.
pub struct Session;

impl Session {
    pub fn begin() -> Self {
        me();
        if let Some(registry) = registry() {
            match reap(&registry, &mut System) {
                Ok(lines) => lines.iter().for_each(|line| eprintln!("slate: {line}")),
                Err(why) => eprintln!("slate: stopping what other runs left: {why}"),
            }
        }
        Self
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        finish();
    }
}

/// The tools the OS's touches run (`adb`, `idb`), listed while they run,
/// and the `idb_companion` idb starts for a simulator listed too.
#[derive(Default)]
pub struct Tracked {
    /// Companion pids already looked at.
    companions: HashSet<u32>,
}

impl Tools for Tracked {
    fn run(&mut self, program: &str, args: &[String], env: &[(String, String)]) -> Result<String, String> {
        let after = |flag: &str| args.iter().position(|arg| arg == flag).and_then(|at| args.get(at + 1)).cloned();
        let device = match program {
            "idb" => after("--udid").map(|id| Device { kind: Kind::Simulator, id }),
            "adb" => after("-s").map(|id| Device { kind: Kind::Android, id }),
            _ => None,
        };
        let udid = device.as_ref().filter(|device| device.kind == Kind::Simulator).map(|device| device.id.clone());
        let since = now();
        let mut result = run(program, args, env, device.clone());
        if let Some(udid) = udid {
            let stale = result.as_ref().is_err_and(|why| why.contains(IDB_STALE));
            if stale && forget_dead_companion(&udid) {
                result = run(program, args, env, device);
            }
            self.find_companion(&udid, since);
        }
        result
    }

    fn start(&mut self, program: &str, args: &[String], env: &[(String, String)], log: &Path) -> Result<u32, String> {
        start(program, args, env, log, None, None)
    }

    fn stop(&mut self, pid: u32) {
        let Some(registry) = registry() else { return };
        if let Ok(taken) = registry.take(|entry| entry.pid == Some(pid) && entry.mine()) {
            stop(&taken, &mut System);
        }
    }
}

impl Tracked {
    /// Lists the companion idb started for `udid` during a call that began
    /// at `since`: the one idb's state names, running `idb_companion` for
    /// that udid, in a process group of its own and left to launchd once
    /// idb exited. One that was running before is someone else's, and left
    /// alone.
    fn find_companion(&mut self, udid: &str, since: u64) {
        let Some(pid) = companion_pid(udid) else { return };
        if !self.companions.insert(pid) {
            return;
        }
        let Some(registry) = registry() else { return };
        if registry.all().unwrap_or_default().iter().any(|entry| entry.pid == Some(pid)) {
            return;
        }
        let Some(process) = ps(&["-o", "pid=,ppid=,pgid=,etime=,command=", "-p", &pid.to_string()]).pop() else {
            return;
        };
        if !is_companion(&process, udid, since) {
            return;
        }
        list(New {
            pid: Some(pid),
            started: process.started,
            command: process.command.split_whitespace().map(str::to_owned).collect(),
            device: Some(Device { kind: Kind::Simulator, id: udid.to_owned() }),
            warm: None,
            stop: Some(["idb", "disconnect", udid].map(str::to_owned).to_vec()),
            by: Some("idb".into()),
            part_of: None,
        });
    }
}

/// Whether `process` is a companion idb started for `udid` during a call
/// that began at `since`.
fn is_companion(process: &Running, udid: &str, since: u64) -> bool {
    process.command.contains("idb_companion")
        && process.command.split_whitespace().any(|word| word == udid)
        && process.pgid == process.pid
        && process.ppid == 1
        && process.started + SLACK >= since
}

/// The pid of the companion idb's state names for `udid`.
fn companion_pid(udid: &str) -> Option<u32> {
    companion_in(&std::fs::read_to_string(IDB_STATE).ok()?, udid)
}

fn companion_in(state: &str, udid: &str) -> Option<u32> {
    let state: serde_json::Value = serde_json::from_str(state).ok()?;
    let found = state.as_array()?.iter().find(|companion| companion["udid"].as_str() == Some(udid))?;
    found["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok())
}

/// When idb's state names a companion for `udid` that's gone, idb fails
/// every call instead of starting another: drops it from idb's state with
/// `idb disconnect`, and says whether it did.
fn forget_dead_companion(udid: &str) -> bool {
    let Some(pid) = companion_pid(udid) else { return false };
    let alive = ps(&["-o", "pid=,ppid=,pgid=,etime=,command=", "-p", &pid.to_string()])
        .iter()
        .any(|process| process.command.contains("idb_companion"));
    if alive {
        return false;
    }
    System.run(&["idb", "disconnect", udid].map(str::to_owned)).is_ok()
}

/// `slate procs`' options.
#[derive(Debug, clap::Args)]
pub struct ProcsArgs {
    /// Print them as JSON.
    #[arg(long)]
    pub json: bool,
    /// Stop every process slate started, kept-warm ones and those a running
    /// slate started too.
    #[arg(long)]
    pub clean: bool,
}

/// `slate procs`: lists the processes slate started, or stops them all.
pub fn command(args: &ProcsArgs) -> Result<(), String> {
    let registry = Registry::open()?;
    if args.clean {
        let all = registry.take(|_| true)?;
        let stopped = stop(&all, &mut System);
        if stopped.is_empty() {
            println!("slate has nothing running");
        }
        for (entry, outcome) in stopped {
            println!("{} {}", said(outcome), describe(&entry));
        }
        return Ok(());
    }
    let entries = registry.all()?;
    let table = System.running();
    if args.json {
        let rows: Vec<serde_json::Value> = entries
            .iter()
            .map(|entry| {
                let mut row = serde_json::to_value(entry).unwrap_or_default();
                row["running"] = (entry.pid.is_none() || entry.running(&table).is_some()).into();
                row["owner_running"] = entry.owner_running(&table).into();
                row
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows).map_err(|error| error.to_string())?);
        return Ok(());
    }
    print!("{}", table_text(&entries, &table, now()));
    Ok(())
}

/// The table `slate procs` prints.
fn table_text(entries: &[Entry], table: &[Running], now: u64) -> String {
    if entries.is_empty() {
        return "slate has nothing running\n".into();
    }
    let mut rows = vec![["PID", "UP", "DEVICE", "STARTED BY", "KEPT", "COMMAND"].map(str::to_owned).to_vec()];
    for entry in entries {
        let pid = match entry.pid {
            Some(pid) if entry.running(table).is_some() => pid.to_string(),
            Some(pid) => format!("{pid} (ended)"),
            None => "device".into(),
        };
        let owner = if entry.owner_running(table) { "running" } else { "gone" };
        let by = entry.by.as_ref().map_or(String::new(), |by| format!(" via {by}"));
        let kept = match (&entry.part_of, entry.warm) {
            (Some(id), _) => match entries.iter().find(|other| &other.id == id).and_then(|other| other.pid) {
                Some(pid) => format!("with {pid}"),
                None => "with (gone)".into(),
            },
            (None, Some(idle)) => format!("idle {}/{}", age(now.saturating_sub(entry.used)), age(idle)),
            (None, None) => "no".into(),
        };
        rows.push(vec![
            pid,
            age(now.saturating_sub(entry.started)),
            entry.device.as_ref().map_or("-".into(), Device::to_string),
            format!("slate {} ({owner}){by}", entry.owner),
            kept,
            entry.line(),
        ]);
    }
    let widths: Vec<usize> = (0..rows[0].len())
        .map(|column| rows.iter().map(|row| row[column].chars().count()).max().unwrap_or(0))
        .collect();
    let mut text = String::new();
    for row in rows {
        let cells: Vec<String> = row.iter().zip(&widths).map(|(cell, width)| format!("{cell:width$}")).collect();
        text.push_str(cells.join("  ").trim_end());
        text.push('\n');
    }
    text
}

/// Seconds as `1h2m`, `3m4s` or `5s`.
fn age(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3600 => format!("{}m{}s", seconds / 60, seconds % 60),
        _ => format!("{}h{}m", seconds / 3600, seconds % 3600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Processes that end on SIGTERM unless `stubborn`, and devices that
    /// are there unless `gone`.
    #[derive(Default)]
    struct Fake {
        now: u64,
        table: Vec<Running>,
        stubborn: HashSet<u32>,
        gone: HashSet<String>,
        signals: Vec<String>,
        ran: Vec<String>,
    }

    impl Host for Fake {
        fn now(&self) -> u64 {
            self.now
        }
        fn running(&mut self) -> Vec<Running> {
            self.table.clone()
        }
        fn signal(&mut self, pid: u32, group: bool, kill: bool) {
            let target = if group { format!("-{pid}") } else { pid.to_string() };
            self.signals.push(format!("{} {target}", if kill { "KILL" } else { "TERM" }));
            if kill || !self.stubborn.contains(&pid) {
                self.table.retain(|process| process.pid != pid);
            }
        }
        fn run(&mut self, command: &[String]) -> Result<(), String> {
            self.ran.push(command.join(" "));
            Ok(())
        }
        fn present(&mut self, device: &Device) -> Option<bool> {
            Some(!self.gone.contains(&device.id))
        }
        fn wait(&mut self, _: Duration) {}
    }

    const NOW: u64 = 1_000_000;

    fn process(pid: u32, pgid: u32, started: u64, command: &str) -> Running {
        Running { pid, ppid: 1, pgid, started, command: command.into() }
    }

    fn entry(id: &str, pid: u32, started: u64, command: &str, owner: u32) -> Entry {
        Entry {
            id: id.into(),
            pid: Some(pid),
            started,
            command: command.split(' ').map(str::to_owned).collect(),
            device: None,
            owner,
            owner_since: NOW - 100,
            warm: None,
            used: NOW - 100,
            stop: None,
            by: None,
            part_of: None,
        }
    }

    fn saved(dir: &Path, entries: &[Entry]) -> Registry {
        let registry = Registry::at(dir);
        registry.change(|all| all.extend(entries.iter().cloned())).unwrap();
        registry
    }

    fn ids(registry: &Registry) -> Vec<String> {
        registry.all().unwrap().into_iter().map(|entry| entry.id).collect()
    }

    #[test]
    fn reaps_what_a_gone_slate_left_and_keeps_a_running_ones() {
        let dir = tempfile::tempdir().unwrap();
        let udid = "10C58C88-F29D-4B4B-9160-338B32728665";
        let mut companion = entry("companion", 300, NOW - 50, &format!("/opt/bin/idb_companion --udid {udid}"), 41);
        companion.stop = Some(vec!["idb".into(), "disconnect".into(), udid.into()]);
        let registry = saved(
            &dir.path().join("home"),
            &[
                // slate 41 was killed: its companion stops, then idb forgets it.
                companion,
                // slate 42 runs: its tap is left alone.
                entry("tap", 400, NOW - 1, "idb ui tap 1 2", 42),
                // A pid the system gave another process since: forgotten, untouched.
                entry("reused", 500, NOW - 3000, "adb shell input tap 1 2", 41),
            ],
        );
        let mut host = Fake {
            now: NOW,
            table: vec![
                process(42, 42, NOW - 200, "slate drive --to sim"),
                process(300, 300, NOW - 51, "/opt/homebrew/bin/idb_companion --udid 10C58C88"),
                process(400, 400, NOW - 1, "python /bin/idb ui tap 1 2"),
                process(500, 500, NOW - 10, "adb shell input tap 1 2"),
                // A slate 41 started since, after the old one's time: not it.
                process(41, 41, NOW - 5, "slate tree"),
            ],
            ..Default::default()
        };
        let lines = reap(&registry, &mut host).unwrap();
        assert_eq!(host.signals, ["TERM -300"], "the companion's process group, and nothing else");
        assert_eq!(host.ran, [format!("idb disconnect {udid}")]);
        assert_eq!(
            lines,
            [format!(
                "stopped /opt/bin/idb_companion --udid {udid} (pid 300): the slate that started it (pid 41) is gone"
            )]
        );
        assert_eq!(ids(&registry), ["tap"]);
    }

    #[test]
    fn keeps_a_warm_process_until_it_idles_or_its_device_goes() {
        let dir = tempfile::tempdir().unwrap();
        let warm = |id: &str, pid: u32, used: u64, device: &str| Entry {
            warm: Some(600),
            used,
            device: Some(Device { kind: Kind::Android, id: device.into() }),
            ..entry(id, pid, NOW - 1000, "adb shell injector", 41)
        };
        let registry = saved(
            dir.path(),
            &[
                warm("fresh", 1, NOW - 10, "emulator-5554"),
                warm("idle", 2, NOW - 601, "emulator-5554"),
                warm("unplugged", 3, NOW - 10, "R5CT"),
                // Stopped by something else, such as a terminal that stops
                // what's left detached from it: forgotten, said nothing of.
                warm("ended", 4, NOW - 10, "emulator-5554"),
            ],
        );
        let mut host = Fake {
            now: NOW,
            table: (1..=3).map(|pid| process(pid, pid, NOW - 1000, "adb shell injector")).collect(),
            gone: HashSet::from(["R5CT".to_owned()]),
            ..Default::default()
        };
        let lines = reap(&registry, &mut host).unwrap();
        assert_eq!(ids(&registry), ["fresh"], "its slate is gone, but it's kept warm");
        assert_eq!(host.signals, ["TERM -2", "TERM -3"]);
        assert!(lines[0].ends_with("unused for 10m1s"), "{lines:?}");
        assert!(lines[1].ends_with("android R5CT is gone"), "{lines:?}");
        assert_eq!(lines.len(), 2, "{lines:?}");
    }

    /// The iPhone's worker, kept warm, and the xcodebuild it runs
    /// WebDriverAgent with, part of it: both listed by slate 41.
    fn worker_and_runner(used: u64) -> [Entry; 2] {
        let device = Some(Device { kind: Kind::Iphone, id: "00008020-X".into() });
        let worker = Entry {
            warm: Some(600),
            used,
            device: device.clone(),
            ..entry("worker", 20, NOW - 900, "/env/bin/python iphone_hid.py 00008020-X", 41)
        };
        let runner = Entry {
            device,
            by: Some("iphone_hid.py".into()),
            part_of: Some("worker".into()),
            ..entry("runner", 30, NOW - 880, "xcodebuild test-without-building -xctestrun x", 41)
        };
        [worker, runner]
    }

    #[test]
    fn a_part_stays_while_what_it_runs_for_does() {
        let dir = tempfile::tempdir().unwrap();
        let registry = saved(dir.path(), &worker_and_runner(NOW - 10));
        let mut host = Fake {
            now: NOW,
            table: vec![
                process(20, 20, NOW - 900, "/env/bin/python iphone_hid.py 00008020-X"),
                process(30, 30, NOW - 880, "/Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild test"),
            ],
            ..Default::default()
        };
        assert_eq!(reap(&registry, &mut host).unwrap(), Vec::<String>::new());
        assert_eq!(
            ids(&registry),
            ["worker", "runner"],
            "slate 41 is gone, but the worker is kept warm, and the runner with it"
        );
        assert!(host.signals.is_empty(), "{:?}", host.signals);
    }

    #[test]
    fn a_part_stops_when_what_it_runs_for_is_killed_outright() {
        let dir = tempfile::tempdir().unwrap();
        let registry = saved(dir.path(), &worker_and_runner(NOW - 10));
        // The worker was killed with kill -9: xcodebuild, in a process
        // group of its own, is still running.
        let mut host = Fake {
            now: NOW,
            table: vec![process(
                30,
                30,
                NOW - 880,
                "/Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild test",
            )],
            ..Default::default()
        };
        let lines = reap(&registry, &mut host).unwrap();
        assert_eq!(host.signals, ["TERM -30"]);
        assert_eq!(
            lines,
            ["stopped xcodebuild test-without-building -xctestrun x (pid 30): what it runs for has stopped"]
        );
        assert!(ids(&registry).is_empty());
    }

    #[test]
    fn a_part_stops_with_what_it_runs_for() {
        // The worker idle too long: stopped, and its runner with it.
        let dir = tempfile::tempdir().unwrap();
        let registry = saved(dir.path(), &worker_and_runner(NOW - 601));
        let mut host = Fake {
            now: NOW,
            table: vec![
                process(20, 20, NOW - 900, "/env/bin/python iphone_hid.py 00008020-X"),
                process(30, 30, NOW - 880, "/Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild test"),
            ],
            ..Default::default()
        };
        let lines = reap(&registry, &mut host).unwrap();
        assert_eq!(host.signals, ["TERM -20", "TERM -30"]);
        assert!(lines[0].ends_with("unused for 10m1s"), "{lines:?}");
        assert!(lines[1].ends_with("what it runs for has stopped"), "{lines:?}");

        // Taken off the list, to be stopped, the runner goes with it.
        let dir = tempfile::tempdir().unwrap();
        let mut other = entry("other", 40, NOW - 5, "adb shell input tap 1 2", 41);
        other.part_of = Some("elsewhere".into());
        let registry = saved(dir.path(), &[worker_and_runner(NOW).to_vec(), vec![other]].concat());
        let taken: Vec<String> =
            registry.take(|entry| entry.id == "worker").unwrap().into_iter().map(|entry| entry.id).collect();
        assert_eq!(taken, ["worker", "runner"]);
        assert_eq!(ids(&registry), ["other"]);
    }

    #[test]
    fn kills_what_sigterm_doesnt_stop_and_signals_only_a_group_leader_as_a_group() {
        let mut host = Fake {
            now: NOW,
            table: vec![process(7, 7, NOW - 5, "idb_companion"), process(8, 2, NOW - 5, "adb")],
            stubborn: HashSet::from([7]),
            ..Default::default()
        };
        let device = Entry {
            pid: None,
            stop: Some(vec!["adb".into(), "shell".into(), "pkill x".into()]),
            ..entry("d", 0, NOW, "x", 1)
        };
        let stopped =
            stop(&[entry("a", 7, NOW - 5, "idb_companion", 1), entry("b", 8, NOW - 4, "adb", 1), device], &mut host);
        let outcomes: Vec<Outcome> = stopped.iter().map(|(_, outcome)| *outcome).collect();
        assert_eq!(outcomes, [Outcome::Killed, Outcome::Stopped, Outcome::Device]);
        assert_eq!(host.signals, ["TERM -7", "TERM 8", "KILL -7"]);
        assert_eq!(host.ran, ["adb shell pkill x"]);
    }

    #[test]
    fn reads_ps() {
        assert_eq!(elapsed("05"), None);
        assert_eq!(elapsed("01:05"), Some(65));
        assert_eq!(elapsed("2:01:05"), Some(7265));
        assert_eq!(elapsed("3-02:01:05"), Some(3 * 86_400 + 7265));
        assert_eq!(
            read_ps("  10692     1 10692    01:05 /opt/homebrew/bin/idb_companion --udid X", 1000),
            Some(process(10692, 10692, 935, "/opt/homebrew/bin/idb_companion --udid X"))
        );
        assert_eq!(read_ps("PID PPID", 1000), None);
    }

    #[test]
    fn reads_a_variable_from_each_process_environment() {
        let text = "  501 /Applications/Hello.app/Contents/MacOS/hello --user ada HOME=/Users/a SLATE_INSTANCE=hello-1a2b-0@9f\n\
                    \x20 502 /bin/sleep 30\n\
                    \x20 503 helper SLATE_INSTANCE_OTHER=x SLATE_INSTANCE=hello-1a2b-1@9f\n\
                    PID COMMAND\n";
        assert_eq!(
            marked_in(text, "SLATE_INSTANCE"),
            [(501, "hello-1a2b-0@9f".to_owned()), (503, "hello-1a2b-1@9f".to_owned())]
        );
        assert!(marked_in(text, "SLATE_NOPE").is_empty());
    }

    #[test]
    fn finds_the_companion_idb_started() {
        let udid = "10C58C88-F29D-4B4B-9160-338B32728665";
        let state = format!(r#"[{{"udid": "{udid}", "is_local": true, "pid": 10692, "path": "/tmp/idb/x.sock"}}]"#);
        assert_eq!(companion_in(&state, udid), Some(10692));
        assert_eq!(companion_in(&state, "other"), None);
        assert_eq!(companion_in("[]", udid), None);
        let companion = Running {
            pid: 10692,
            ppid: 1,
            pgid: 10692,
            started: NOW,
            command: format!("/opt/homebrew/bin/idb_companion --udid {udid} --grpc-domain-sock /tmp/idb/x.sock"),
        };
        assert!(is_companion(&companion, udid, NOW - 1));
        assert!(!is_companion(&companion, udid, NOW + 10), "running before the call: someone else's");
        assert!(!is_companion(&companion, "51D80CAB-402C-404C-97FF-7A7CBFBCEE87", NOW));
        assert!(!is_companion(&Running { ppid: 500, ..companion.clone() }, udid, NOW), "another program's child");
    }

    #[test]
    fn lists_what_runs_and_who_started_it() {
        let mut warm = entry("w", 9, NOW - 125, "adb -s emulator-5554 shell injector", 41);
        warm.warm = Some(600);
        warm.used = NOW - 30;
        warm.device = Some(Device { kind: Kind::Android, id: "emulator-5554".into() });
        let mut companion = entry("c", 300, NOW - 5, "idb_companion --udid X", 42);
        companion.by = Some("idb".into());
        let table = [process(9, 9, NOW - 125, "adb"), process(42, 42, NOW - 200, "slate")];
        let [worker, runner] = worker_and_runner(NOW - 30);
        let text = table_text(&[warm, companion, worker, runner], &table, NOW);
        let lines: Vec<&str> = text.lines().collect();
        fn cells(line: &str) -> Vec<&str> {
            line.split("  ").map(str::trim).filter(|cell| !cell.is_empty()).collect()
        }
        assert_eq!(cells(lines[0]), ["PID", "UP", "DEVICE", "STARTED BY", "KEPT", "COMMAND"]);
        assert_eq!(
            cells(lines[1]),
            [
                "9",
                "2m5s",
                "android emulator-5554",
                "slate 41 (gone)",
                "idle 30s/10m0s",
                "adb -s emulator-5554 shell injector"
            ]
        );
        assert_eq!(lines[0].find("UP"), lines[1].find("2m5s"), "columns line up");
        assert!(lines[2].starts_with("300 (ended)  5s"), "{}", lines[2]);
        assert!(lines[2].contains("slate 42 (running) via idb"), "{}", lines[2]);
        assert!(lines[3].contains("idle 30s/10m0s"), "{}", lines[3]);
        assert_eq!(
            cells(lines[4])[3..],
            ["slate 41 (gone) via iphone_hid.py", "with 20", "xcodebuild test-without-building -xctestrun x"]
        );
        assert_eq!(table_text(&[], &table, NOW), "slate has nothing running\n");
    }

    #[test]
    fn a_tools_leftovers_dont_hold_its_output_and_a_run_stops_what_it_started() {
        // The child leaves a grandchild holding its stdout, the way idb
        // leaves idb_companion: the run returns as the child exits.
        let start = Instant::now();
        let out = run("sh", &["-c".into(), "(sleep 3 &); echo hi".into()], &[], None).unwrap();
        assert_eq!(out, "hi\n");
        assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
        let failed = run("sh", &["-c".into(), "echo nope >&2; exit 3".into()], &[], None).unwrap_err();
        assert_eq!(failed, "sh -c echo nope >&2; exit 3 failed (exit status: 3): nope");

        // A real process, listed, stopped as a group.
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::at(dir.path());
        let mut sleeper = Command::new("sleep");
        std::os::unix::process::CommandExt::process_group(&mut sleeper, 0);
        let child = sleeper.arg("30").spawn().unwrap();
        let pid = child.id();
        let entry = New {
            pid: Some(pid),
            started: now(),
            command: vec!["sleep".into(), "30".into()],
            device: None,
            warm: None,
            stop: None,
            by: None,
            part_of: None,
        }
        .entry();
        registry.add(entry.clone()).unwrap();
        assert!(entry.running(&System.running()).is_some());
        let taken = registry.take(Entry::mine).unwrap();
        let stopped = stop(&taken, &mut System);
        assert_eq!(stopped[0].1, Outcome::Stopped);
        let mut child = child;
        child.wait().unwrap();
        assert!(entry.running(&System.running()).is_none());
        assert!(registry.all().unwrap().is_empty());
    }
}
