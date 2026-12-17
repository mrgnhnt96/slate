//! App instances slate launches for a run: hidden Mac apps serving
//! `docs/protocol.md` on a port of their own, with a fresh token and a data
//! folder seeded from the project's.
//!
//! Each instance has a slot: `$SLATE_HOME/instances/<app>-<key>-<slot>`,
//! where `key` stands for what was launched (the app, its arguments, size,
//! environment and seed). Beside it are its record (`.json`, readable only by
//! this user, as it holds the token), its lease (`.lock`), its log (`.log`)
//! and its data folder (`.data`).
//!
//! A data folder is seeded from a folder of the project's, or from a golden
//! instance's data folder while that instance isn't running. Where the disk
//! allows (APFS) the seed is cloned copy-on-write, else copied.
//!
//! - A lease is an OS lock on the `.lock` file, held while a run drives the
//!   instance: two runs never drive one instance, and a run that crashes
//!   lets go of it with its last breath.
//! - An instance a run launched for itself is quit when the run ends. A
//!   watcher process (`slate watch-instance`) holds the read end of a pipe
//!   from the run, so when the run dies any other way (a crash, Ctrl-C, a
//!   kill) the pipe closes and the watcher quits the app.
//! - An instance launched to be reused (`reuse`, or `slate up`) stays after
//!   the run, and the next run takes it while it still answers `GET /info`,
//!   only when it was launched the same way: its record keeps the settings
//!   it was launched with, and a run with other settings says which differ
//!   and launches a fresh one. `slate cleanup` quits the ones left over.
//! - An instance whose process outlives SIGKILL is marked stuck: no run
//!   reuses it or its slot while it lives, and `slate cleanup` tries again.
//! - Each app is launched with `SLATE_INSTANCE` set to its id and a hash of
//!   the folder its record is in, so `slate cleanup` finds the app processes
//!   slate launched whose record is gone (strays) and quits them too.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use slate::look::Key;
use slate::protocol::{ENV_ENABLED, ENV_SIZE};
use slate::wire::{ENV_PORT, ENV_TOKEN, Info, PROTOCOL};

use crate::client::{Client, Failure};
use crate::config::{AppSettings, Seed, SeedCopy, SeedFrom, Vars};
use crate::connect::{free_port, new_token};

/// The data folder's path, given to the app as this variable and as `${data}`.
pub const ENV_DATA: &str = "SLATE_DATA";

/// Marks the processes of an instance: `<id>@<hash of the instances folder>`.
pub const ENV_INSTANCE: &str = "SLATE_INSTANCE";

/// The most slots one app has, all runs together.
const MAX_SLOTS: usize = 32;

/// How long a health check waits for `GET /info`.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);

/// `$SLATE_HOME`, or `~/.slate`.
pub fn home() -> Result<PathBuf, String> {
    match std::env::var_os("SLATE_HOME") {
        // Absolute, as apps get paths inside it and run in another folder.
        Some(home) => std::path::absolute(home).map_err(|error| format!("SLATE_HOME: {error}")),
        None => Ok(PathBuf::from(std::env::var_os("HOME").ok_or("HOME isn't set")?).join(".slate")),
    }
}

/// Where instances are kept.
pub fn instances_dir() -> Result<PathBuf, String> {
    Ok(home()?.join("instances"))
}

/// An instance slate launched, as saved in its `.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    /// What was launched, so a run reuses only the same app.
    pub key: String,
    pub slot: usize,
    pub pid: u32,
    /// The process's start time from `ps`, so a pid the system gave to
    /// another process since is never stopped.
    pub started: String,
    pub port: u16,
    pub token: String,
    /// The app and its arguments as launched.
    pub app: Vec<String>,
    /// Left running after the run, to be reused.
    pub keep: bool,
    /// The `slate` that launched it.
    pub launched_by: u32,
    /// How `GET /info` described it.
    pub about: String,
    /// The settings it was launched with, by name, to say which differ from
    /// a run's ([`Want::settings`]); empty for one an older slate launched.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, String>,
    /// Its process outlived SIGKILL: never reused while it runs.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stuck: bool,
}

impl Record {
    pub fn client(&self) -> Client {
        Client::new(self.port, &self.token)
    }

    fn save(&self, dir: &Path) -> Result<(), String> {
        use std::os::unix::fs::OpenOptionsExt;
        make_dir(dir)?;
        let path = dir.join(format!("{}.json", self.id));
        let partial = dir.join(format!("{}.json.partial", self.id));
        let _ = std::fs::remove_file(&partial);
        let text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&partial)
            .map_err(|error| format!("writing {}: {error}", partial.display()))?;
        file.write_all(text.as_bytes()).map_err(|error| error.to_string())?;
        std::fs::rename(&partial, &path).map_err(|error| format!("writing {}: {error}", path.display()))
    }

    pub fn load(dir: &Path, id: &str) -> Option<Self> {
        let text = std::fs::read_to_string(dir.join(format!("{id}.json"))).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Every saved instance, by id.
    pub fn all(dir: &Path) -> Vec<Self> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = entries
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.strip_suffix(".json").map(str::to_owned))
            .collect();
        ids.sort();
        ids.iter().filter_map(|id| Self::load(dir, id)).collect()
    }

    fn forget(&self, dir: &Path) {
        let _ = std::fs::remove_file(dir.join(format!("{}.json", self.id)));
    }

    /// Whether its process is the one slate launched, still running.
    pub fn alive(&self) -> bool {
        started(self.pid).is_some_and(|started| started == self.started)
    }

    /// Quits it, its whole process group, if it's still the process slate
    /// launched: SIGTERM, then SIGKILL after two seconds. Gives whether it's
    /// gone.
    pub fn quit(&self) -> bool {
        !self.alive() || stop(self.pid)
    }

    /// Quits it and forgets it; one whose process outlives SIGKILL is kept,
    /// marked stuck. Gives whether it's gone.
    fn retire(&mut self, dir: &Path) -> bool {
        self.retire_with(dir, Self::quit)
    }

    fn retire_with(&mut self, dir: &Path, quit: impl FnOnce(&Self) -> bool) -> bool {
        if quit(self) {
            self.forget(dir);
            return true;
        }
        self.stuck = true;
        if let Err(why) = self.save(dir) {
            eprintln!("slate: marking {} stuck: {why}", self.id);
        }
        false
    }

    /// Why it's stuck, for a line.
    fn stuck_line(&self) -> String {
        format!("{} (pid {}) outlived SIGKILL; slate cleanup tries again", self.id, self.pid)
    }
}

fn make_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(|error| format!("making {}: {error}", dir.display()))
}

/// A running process's start time, or `None` when it's gone (a zombie
/// counts as gone).
pub fn started(pid: u32) -> Option<String> {
    let output = Command::new("ps").args(["-o", "stat=,lstart=", "-p", &pid.to_string()]).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let (stat, start) = text.trim().split_once(char::is_whitespace)?;
    (!stat.starts_with('Z')).then(|| start.trim().to_owned())
}

/// SIGTERM to the process group `pid` leads (the process alone when it
/// leads none), then SIGKILL when it's still there after two seconds. Gives
/// whether it's gone.
fn stop(pid: u32) -> bool {
    let signal = |signal: &str| {
        let group = Command::new("kill").args([signal, "--", &format!("-{pid}")]).stderr(Stdio::null()).status();
        if !group.is_ok_and(|status| status.success()) {
            let _ = Command::new("kill").args([signal, &pid.to_string()]).stderr(Stdio::null()).status();
        }
    };
    let gone_within = |time: Duration| {
        let start = Instant::now();
        loop {
            if started(pid).is_none() {
                return true;
            }
            if start.elapsed() >= time {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    signal("-TERM");
    if gone_within(Duration::from_secs(2)) {
        return true;
    }
    signal("-KILL");
    gone_within(Duration::from_secs(1))
}

/// A short stable hash (FNV-1a), for the key in an instance's id.
fn hash(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")[..10].to_owned()
}

/// What to launch, with the variables filled in except slate's own names.
#[derive(Clone, Debug, PartialEq)]
pub struct Want {
    pub app: AppSettings,
    pub vars: Vars,
    /// For the app's server to answer.
    pub timeout: Duration,
}

/// Leaves `${data}`, `${port}` and `${slot}` for each instance to fill.
fn keep_built_ins() -> Vec<(&'static str, String)> {
    crate::config::BUILT_INS.iter().map(|name| (*name, format!("$${{{name}}}"))).collect()
}

impl Want {
    /// Stands for what's launched: the same app, arguments, size, shown,
    /// environment and seed give the same key.
    pub fn key(&self) -> Result<String, String> {
        let keep = keep_built_ins();
        let args = self.app.args.iter().map(|arg| self.vars.expand(arg, &keep)).collect::<Result<Vec<_>, _>>()?;
        let env: BTreeMap<&String, String> = self
            .app
            .env
            .iter()
            .map(|(name, value)| Ok((name, self.vars.expand(value, &keep)?)))
            .collect::<Result<_, String>>()?;
        // A folder is absolute, so it never reads as an instance.
        let seed = self.app.seed.as_ref().map(|seed| (seed.from.to_string(), seed.copy));
        let mut what = serde_json::json!({
            "program": self.app.program,
            "args": args,
            "size": self.app.size.map(|size| size.to_string()),
            "shown": self.app.shown,
            "env": env,
            "seed": seed,
            "cwd": self.app.cwd,
        });
        // Left out when nothing is set, so instances kept before still match.
        if !self.app.look.is_empty() {
            what["look"] = serde_json::json!(self.app.look.values().collect::<Vec<_>>());
        }
        Ok(hash(&what.to_string()))
    }

    /// What's launched, by name, readable: the settings [`Want::key`] stands
    /// for, kept in an instance's record to say which differ from a run's.
    /// One that isn't set is left out.
    pub fn settings(&self) -> Result<BTreeMap<String, String>, String> {
        let keep: Vec<(&str, String)> =
            crate::config::BUILT_INS.iter().map(|name| (*name, format!("${{{name}}}"))).collect();
        let args = self.app.args.iter().map(|arg| self.vars.expand(arg, &keep)).collect::<Result<Vec<_>, _>>()?;
        let mut settings = BTreeMap::from([
            ("app".to_owned(), self.app.program.clone()),
            ("args".to_owned(), serde_json::json!(args).to_string()),
            ("shown".to_owned(), if self.app.shown { "yes" } else { "no" }.to_owned()),
            ("folder".to_owned(), self.app.cwd.display().to_string()),
        ]);
        if let Some(size) = self.app.size {
            settings.insert("size".into(), size.to_string());
        }
        for (name, value) in &self.app.env {
            settings.insert(format!("env {name}"), self.vars.expand(value, &keep)?);
        }
        if let Some(seed) = &self.app.seed {
            let copy = match seed.copy {
                SeedCopy::Each => "copied before each launch",
                SeedCopy::Once => "copied once",
            };
            settings.insert("seed".into(), format!("{} ({copy})", seed.from));
        }
        for (key, value) in self.app.look.iter() {
            settings.insert(key.name().to_owned(), value.to_owned());
        }
        Ok(settings)
    }

    /// The id of the instance in `slot`.
    pub fn id(&self, slot: usize) -> Result<String, String> {
        let name = Path::new(&self.app.program).file_name().map_or("app".into(), |name| name.to_string_lossy());
        let name: String =
            name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        Ok(format!("{name}-{}-{slot}", self.key()?))
    }
}

/// The settings that differ between an instance's and a run's, a phrase
/// each, such as `size was 800x600, now 1024x768`.
pub fn differences(was: &BTreeMap<String, String>, now: &BTreeMap<String, String>) -> Vec<String> {
    let names: std::collections::BTreeSet<&String> = was.keys().chain(now.keys()).collect();
    names
        .into_iter()
        .filter_map(|name| {
            let (before, after) = (was.get(name), now.get(name));
            let said = |value: Option<&String>| value.map_or("not set".to_owned(), String::clone);
            (before != after).then(|| format!("{name} was {}, now {}", said(before), said(after)))
        })
        .collect()
}

/// The value of [`ENV_INSTANCE`] for the instance `id` in `dir`.
fn marker(dir: &Path, id: &str) -> String {
    format!("{id}@{}", hash(&dir.display().to_string()))
}

/// What a launch runs, for `Spawn`.
#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    pub log: PathBuf,
    pub port: u16,
}

/// Starts an app, so tests can stand in for it.
pub trait Spawn {
    /// Starts it in a process group of its own, so a Ctrl-C in the terminal
    /// reaches the run and not the app, and gives its pid.
    fn spawn(&mut self, plan: &Plan) -> Result<u32, String>;
}

/// The real thing.
pub struct System;

impl Spawn for System {
    fn spawn(&mut self, plan: &Plan) -> Result<u32, String> {
        use std::os::unix::process::CommandExt;
        let out = File::create(&plan.log).map_err(|error| format!("making {}: {error}", plan.log.display()))?;
        let err = out.try_clone().map_err(|error| error.to_string())?;
        let mut command = Command::new(&plan.program);
        for key in Key::ALL {
            command.env_remove(key.env());
        }
        command.env_remove(ENV_INSTANCE);
        let child = command
            .args(&plan.args)
            .envs(plan.env.iter().map(|(name, value)| (name, value)))
            .current_dir(&plan.cwd)
            .stdin(Stdio::null())
            .stdout(out)
            .stderr(err)
            .process_group(0)
            .spawn()
            .map_err(|error| format!("launching {}: {error}", plan.program))?;
        Ok(child.id())
    }
}

/// An instance a run holds: nothing else drives it until it's dropped.
/// Dropping it quits the app unless it's kept.
pub struct Lease {
    pub record: Record,
    /// It was running already and answered.
    pub reused: bool,
    dir: PathBuf,
    /// Held for the lease: the OS lets go of it when this process ends.
    lock: Option<File>,
    /// The write end of the watcher's pipe.
    watcher: Option<ChildStdin>,
}

impl Lease {
    pub fn client(&self) -> Client {
        self.record.client()
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if !self.record.keep && !self.record.retire(&self.dir) {
            eprintln!("slate: {}; no run reuses it, and slate cleanup tries again", self.record.stuck_line());
        }
        // Let go of the slot, then the watcher: it finds nothing to do.
        self.lock.take();
        self.watcher.take();
    }
}

/// Tries to take the lease on `id`: `None` when another run holds it.
fn try_lock(dir: &Path, id: &str) -> Result<Option<File>, String> {
    let file = open_lock(dir, id)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(format!("locking {id}.lock: {error}")),
    }
}

fn open_lock(dir: &Path, id: &str) -> Result<File, String> {
    make_dir(dir)?;
    let path = dir.join(format!("{id}.lock"));
    std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|error| format!("opening {}: {error}", path.display()))
}

/// Whether a run holds the lease on `id` now.
pub fn leased(dir: &Path, id: &str) -> bool {
    matches!(try_lock(dir, id), Ok(None))
}

/// Instances under one folder, launched through `spawn`.
pub struct Instances<'a> {
    pub dir: PathBuf,
    pub spawn: &'a mut dyn Spawn,
    /// Start a watcher for each instance launched for the run alone.
    pub watch: bool,
    /// Says what it does (reusing, launching, a port that was taken).
    pub say: &'a mut dyn FnMut(&str),
}

impl Instances<'_> {
    /// Takes `count` instances of `want`: ones left running to reuse when
    /// `want.app.reuse` and they answer, else fresh ones. `keep` leaves the
    /// fresh ones running after the run. Each instance is leased: one a
    /// run holds is skipped.
    pub fn acquire(&mut self, want: &Want, count: usize, keep: bool) -> Result<Vec<Lease>, String> {
        self.reap();
        let settings = want.settings()?;
        if want.app.reuse {
            self.say_mismatches(&want.key()?, &settings);
        }
        let mut leases = Vec::new();
        for slot in 0..MAX_SLOTS {
            if leases.len() == count {
                return Ok(leases);
            }
            let id = want.id(slot)?;
            let Some(lock) = try_lock(&self.dir, &id)? else {
                continue;
            };
            if let Some(mut old) = Record::load(&self.dir, &id) {
                if old.stuck && old.alive() {
                    (self.say)(&format!("skipping {}", old.stuck_line()));
                    continue;
                }
                if want.app.reuse && old.keep && old.alive() {
                    // An older slate's record has no settings: its key matched.
                    let differ = differences(&old.settings, &settings);
                    match healthy(&old) {
                        Ok(_) if old.settings.is_empty() || differ.is_empty() => {
                            (self.say)(&format!("reusing {} on port {} (pid {})", old.id, old.port, old.pid));
                            leases.push(self.lease(old, true, lock, None));
                            continue;
                        }
                        Ok(_) => (self.say)(&format!(
                            "relaunching {}: it was launched with other settings: {}",
                            old.id,
                            differ.join("; ")
                        )),
                        Err(problem) => (self.say)(&format!("relaunching {}: {problem}", old.id)),
                    }
                }
                if !old.retire(&self.dir) {
                    (self.say)(&format!("skipping {}", old.stuck_line()));
                    continue;
                }
            }
            // A failed launch drops the leases taken so far, quitting theirs.
            let lease = self.launch(want, slot, &id, keep || want.app.reuse, lock)?;
            leases.push(lease);
        }
        Err(format!("{} instances of {} are in use already", MAX_SLOTS, want.app.program))
    }

    /// When no kept instance was launched the way `settings` say, says which
    /// settings differ for each kept one of the same app, left running.
    fn say_mismatches(&mut self, key: &str, settings: &BTreeMap<String, String>) {
        let records = Record::all(&self.dir);
        let usable = |record: &Record| record.keep && !record.stuck && record.alive();
        if records.iter().any(|record| record.key == key && usable(record)) {
            return;
        }
        let others = records
            .iter()
            .filter(|record| record.key != key && record.settings.get("app") == settings.get("app") && usable(record));
        for old in others {
            (self.say)(&format!(
                "not reusing {} (pid {}), launched with other settings: {}; launching a fresh one (slate cleanup quits the old one)",
                old.id,
                old.pid,
                differences(&old.settings, settings).join("; ")
            ));
        }
    }

    fn lease(&self, record: Record, reused: bool, lock: File, watcher: Option<ChildStdin>) -> Lease {
        Lease { record, reused, dir: self.dir.clone(), lock: Some(lock), watcher }
    }

    /// Launches `want` in `slot`, seeds its data and waits for its server.
    fn launch(&mut self, want: &Want, slot: usize, id: &str, keep: bool, lock: File) -> Result<Lease, String> {
        let data = self.dir.join(format!("{id}.data"));
        if seed(want.app.seed.as_ref(), &self.dir, id)? {
            (self.say)(&format!("seeded {} from {}", data.display(), want.app.seed.as_ref().unwrap().from));
        }
        let port = pick_port(want.app.port.map(|port| port.saturating_add(slot as u16)), &mut *self.say)?;
        let token = new_token()?;
        let built_ins = [("data", data.display().to_string()), ("port", port.to_string()), ("slot", slot.to_string())];
        let args = want.app.args.iter().map(|arg| want.vars.expand(arg, &built_ins)).collect::<Result<Vec<_>, _>>()?;
        let mut env = Vec::new();
        for (name, value) in &want.app.env {
            env.push((name.clone(), want.vars.expand(value, &built_ins)?));
        }
        env.extend([
            (ENV_TOKEN.to_owned(), token.clone()),
            (ENV_PORT.to_owned(), port.to_string()),
            (ENV_DATA.to_owned(), data.display().to_string()),
            (ENV_INSTANCE.to_owned(), marker(&self.dir, id)),
        ]);
        if !want.app.shown {
            env.push((ENV_ENABLED.to_owned(), "1".to_owned()));
        }
        if let Some(size) = want.app.size {
            env.push((ENV_SIZE.to_owned(), size.to_string()));
        }
        // After the app's own, so TZ is the zone the run sets.
        env.extend(want.app.look.env());
        let log = self.dir.join(format!("{id}.log"));
        let plan = Plan { program: want.app.program.clone(), args, env, cwd: want.app.cwd.clone(), log, port };
        let pid = self.spawn.spawn(&plan)?;
        let mut record = Record {
            id: id.to_owned(),
            key: want.key()?,
            slot,
            pid,
            // Read right away: an app that quits at once has none.
            started: started(pid).unwrap_or_default(),
            port,
            token,
            app: std::iter::once(plan.program.clone()).chain(plan.args.iter().cloned()).collect(),
            keep,
            launched_by: std::process::id(),
            about: String::new(),
            settings: want.settings()?,
            stuck: false,
        };
        // Saved before the wait, so a run that dies now leaves it to the
        // watcher or to slate cleanup.
        record.save(&self.dir)?;
        let watcher = if keep || !self.watch { None } else { start_watcher(id) };
        // Held while it starts, so a failed start quits it.
        let mut lease = self.lease(record.clone(), false, lock, watcher);
        let info = wait_until_up(&record, &plan.log, want.timeout).inspect_err(|_| {
            // Even one meant to be kept: it never came up.
            lease.record.keep = false;
        })?;
        record.about = info.describe();
        record.save(&self.dir)?;
        (self.say)(&format!("launched {} on port {} (pid {pid}): {}", id, port, record.about));
        lease.record = record;
        Ok(lease)
    }

    /// Forgets instances that are gone, and quits ones a run launched for
    /// itself that died without quitting them (its watcher should have).
    pub fn reap(&mut self) {
        for record in Record::all(&self.dir) {
            if leased(&self.dir, &record.id) {
                continue;
            }
            if !record.alive() {
                record.forget(&self.dir);
            } else if !record.keep && !record.stuck && started(record.launched_by).is_none() {
                (self.say)(&format!("quitting {}, left by a run that ended (pid {})", record.id, record.launched_by));
                let mut record = record;
                if !record.retire(&self.dir) {
                    (self.say)(&record.stuck_line());
                }
            }
        }
    }
}

/// Seeds the data folder of instance `id` in `dir`: before each launch, or
/// only when it isn't there yet. With no seed, it's made empty if missing.
/// Gives whether it seeded.
pub fn seed(seed: Option<&Seed>, dir: &Path, id: &str) -> Result<bool, String> {
    let data = dir.join(format!("{id}.data"));
    let Some(seed) = seed else {
        make_dir(&data)?;
        return Ok(false);
    };
    if matches!(&seed.from, SeedFrom::Instance(golden) if golden == id) {
        return Err(format!("instance {id} can't be seeded from itself; give [seed] instance another one"));
    }
    if seed.copy == SeedCopy::Once && data.exists() {
        return Ok(false);
    }
    // The golden instance's lock is held until its data is copied.
    let (from, _golden) = match &seed.from {
        SeedFrom::Dir(from) => {
            if !from.is_dir() {
                return Err(format!("the seed folder {} isn't there", from.display()));
            }
            (from.clone(), None)
        }
        SeedFrom::Instance(golden) => {
            let (from, lock) = hold_golden(dir, golden)?;
            (from, Some(lock))
        }
    };
    let partial = data.with_extension("data.partial");
    let _ = std::fs::remove_dir_all(&partial);
    copy_seed(&from, &partial).map_err(|error| format!("copying {}: {error}", from.display()))?;
    if data.exists() {
        std::fs::remove_dir_all(&data).map_err(|error| format!("clearing {}: {error}", data.display()))?;
    }
    std::fs::rename(&partial, &data).map_err(|error| format!("making {}: {error}", data.display()))?;
    Ok(true)
}

/// A golden instance's data folder, and a lock that keeps runs from starting
/// it while it's read. Several seeds can read it at once. Refused while it
/// runs, as its data may be half written.
fn hold_golden(dir: &Path, id: &str) -> Result<(PathBuf, File), String> {
    let data = dir.join(format!("{id}.data"));
    if !data.is_dir() {
        return Err(format!(
            "no golden instance {id}: {} isn't there; slate up launches an instance and prints its id",
            data.display()
        ));
    }
    let lock = open_lock(dir, id)?;
    match lock.try_lock_shared() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(format!("golden instance {id} is in use by a run; seed from it once the run ends"));
        }
        Err(std::fs::TryLockError::Error(error)) => return Err(format!("locking golden instance {id}: {error}")),
    }
    if let Some(record) = Record::load(dir, id)
        && record.alive()
    {
        return Err(format!(
            "golden instance {id} is running (pid {}); quit it first (slate cleanup keeps its data)",
            record.pid
        ));
    }
    Ok((data, lock))
}

/// Clones `from` as `to`, which mustn't exist, sharing its blocks until
/// either side changes; copies it where the disk can't (another volume, a
/// disk that isn't APFS, another system).
fn copy_seed(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        use rustix::fs::{CWD, CloneFlags, fclonefileat};
        // Opened, so a seed folder that's a link clones what it points at.
        if fclonefileat(File::open(from)?, CWD, to, CloneFlags::empty()).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_dir_all(to);
    }
    copy_dir(from, to)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(std::fs::read_link(entry.path())?, &target)?;
        } else if kind.is_file() {
            // A socket or pipe an app left in its data has nothing to copy.
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// `wanted` when nothing listens on it, else a free port.
pub fn pick_port(wanted: Option<u16>, say: &mut dyn FnMut(&str)) -> Result<u16, String> {
    let Some(port) = wanted else {
        return free_port();
    };
    if TcpListener::bind(("127.0.0.1", port)).is_ok() {
        return Ok(port);
    }
    let free = free_port()?;
    say(&format!("port {port} is taken; using {free}"));
    Ok(free)
}

/// Asks `GET /info` until the app's server answers, giving up when the app
/// quits or `timeout` runs out; then the end of its log says why.
fn wait_until_up(record: &Record, log: &Path, timeout: Duration) -> Result<Info, String> {
    let client = record.client();
    let start = Instant::now();
    let tail = || {
        let text = std::fs::read_to_string(log).unwrap_or_default();
        let lines: Vec<&str> = text.lines().collect();
        match lines.len() {
            0 => format!(" (its log {} is empty)", log.display()),
            n => format!("; the end of {}:\n{}", log.display(), lines[n.saturating_sub(10)..].join("\n")),
        }
    };
    loop {
        match client.info() {
            Ok(info) => return check_protocol(info),
            Err(Failure::Server { code, .. }) if code == "unauthorized" => {
                return Err(format!(
                    "{} turned its token down: is another app serving on port {}?",
                    record.app[0], record.port
                ));
            }
            Err(Failure::Server { code, message, .. }) => return Err(format!("GET /info: {message} ({code})")),
            Err(Failure::Unreachable(_)) => {}
        }
        if started(record.pid).is_none() {
            return Err(format!("{} quit before its server answered{}", record.app[0], tail()));
        }
        if start.elapsed() > timeout {
            return Err(format!(
                "{} didn't answer on port {} in {:.1}s; does it start slate's server?{}",
                record.app[0],
                record.port,
                timeout.as_secs_f32(),
                tail()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn check_protocol(info: Info) -> Result<Info, String> {
    if info.protocol == PROTOCOL {
        Ok(info)
    } else {
        Err(format!("{} speaks protocol {}; this slate knows protocol {PROTOCOL}", info.server, info.protocol))
    }
}

/// Whether an instance answers `GET /info` with the protocol slate knows.
pub fn healthy(record: &Record) -> Result<Info, String> {
    if !record.alive() {
        return Err("its process is gone".into());
    }
    let client = Client::with_timeout(record.port, &record.token, HEALTH_TIMEOUT);
    client.info().map_err(|failure| format!("GET /info: {failure}")).and_then(check_protocol)
}

/// Starts `slate watch-instance` for `id`, holding its stdin; `None` when it
/// can't start (the run still quits the app when it ends normally).
fn start_watcher(id: &str) -> Option<ChildStdin> {
    use std::os::unix::process::CommandExt;
    let exe = std::env::current_exe().ok()?;
    let mut child = Command::new(exe)
        .args(["watch-instance", id, "--owner", &std::process::id().to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Out of the terminal's process group, so a Ctrl-C leaves it to do its job.
        .process_group(0)
        .spawn()
        .ok()?;
    child.stdin.take()
}

/// `slate watch-instance`: waits for the run that launched `id` to end,
/// then quits the app unless the run did or it's being kept.
pub fn watch(id: &str, owner: u32) -> Result<(), String> {
    let mut sink = [0u8; 64];
    while std::io::stdin().read(&mut sink).is_ok_and(|read| read > 0) {}
    let dir = instances_dir()?;
    let Some(record) = Record::load(&dir, id) else {
        return Ok(());
    };
    // Another run may have the slot now; the lock says the owner let go.
    let Some(_lock) = try_lock(&dir, id)? else {
        return Ok(());
    };
    if record.launched_by == owner && !record.keep {
        let mut record = record;
        record.retire(&dir);
    }
    Ok(())
}

/// `slate cleanup`: quits instances slate left running, then app processes
/// slate launched that have no record. One a run holds is left alone unless
/// `all`. `data` removes their data folders too.
pub fn cleanup(all: bool, data: bool) -> Result<Vec<String>, String> {
    cleanup_in(&instances_dir()?, all, data)
}

fn cleanup_in(dir: &Path, all: bool, data: bool) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    for mut record in Record::all(dir) {
        let lock = try_lock(dir, &record.id)?;
        if lock.is_none() && !all {
            done.push(format!("left {} (pid {}): a run is using it; --all quits it too", record.id, record.pid));
            continue;
        }
        let was = if record.alive() { "quit" } else { "forgot" };
        if !record.retire(dir) {
            done.push(format!("couldn't quit {}: marked stuck, so no run reuses it", record.stuck_line()));
            continue;
        }
        let _ = std::fs::remove_file(dir.join(format!("{}.log", record.id)));
        done.push(format!("{was} {} (pid {}, port {})", record.id, record.pid, record.port));
    }
    done.extend(sweep(dir, all, &crate::procs::marked(ENV_INSTANCE)));
    if data && let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some(id) = name.strip_suffix(".data") else {
                continue;
            };
            if !all && leased(dir, id) {
                continue;
            }
            std::fs::remove_dir_all(entry.path()).map_err(|error| format!("removing {name}: {error}"))?;
            done.push(format!("removed {name}"));
        }
    }
    Ok(done)
}

/// Quits the processes `marked` ([`ENV_INSTANCE`] and its value, as
/// [`crate::procs::marked`] gives them) for an instance in `dir` that has no
/// record: strays, such as an app whose record was removed or a helper it
/// started that outlived it. One whose instance a run is launching (it holds
/// the lease, the record not yet saved) is left alone unless `all`.
fn sweep(dir: &Path, all: bool, marked: &[(u32, String)]) -> Vec<String> {
    let suffix = format!("@{}", hash(&dir.display().to_string()));
    let mut done = Vec::new();
    for (pid, value) in marked {
        let Some(id) = value.strip_suffix(&suffix) else { continue };
        if *pid == std::process::id() || Record::load(dir, id).is_some() || (!all && leased(dir, id)) {
            continue;
        }
        // Quit already with the process group of another stray.
        if started(*pid).is_none() {
            continue;
        }
        done.push(match stop(*pid) {
            true => format!("quit a stray process of {id} (pid {pid}): it had no record"),
            false => format!("couldn't quit a stray process of {id} (pid {pid}): it outlived SIGKILL"),
        });
    }
    done
}

/// One instance's health, for `slate health`.
#[derive(Debug)]
pub struct Health {
    pub record: Record,
    pub leased: bool,
    pub answer: Result<Info, String>,
}

/// The health of every instance, or of those whose key is `key`.
pub fn health(key: Option<&str>) -> Result<Vec<Health>, String> {
    let dir = instances_dir()?;
    Ok(Record::all(&dir)
        .into_iter()
        .filter(|record| key.is_none_or(|key| record.key == key))
        .map(|record| Health { leased: leased(&dir, &record.id), answer: healthy(&record), record })
        .collect())
}

/// Settings shared by the commands that read `slate.toml`.
#[derive(Debug, Default, clap::Args)]
pub struct ProjectArgs {
    /// The project file. The nearest slate.toml in this folder or above when left out.
    #[arg(long, value_name = "FILE")]
    pub config: Option<PathBuf>,
    /// A variable's value, NAME=VALUE; wins over slate.toml and the environment.
    #[arg(long = "var", value_name = "NAME=VALUE", value_parser = crate::config::parse_var)]
    pub vars: Vec<(String, String)>,
}

#[derive(Debug, clap::Args)]
pub struct ConfigArgs {
    #[command(flatten)]
    pub project: ProjectArgs,
    /// Print this [env.<name>] too, and the file each of its keys came from.
    #[arg(long, value_name = "NAME")]
    pub env: Option<String>,
    /// Test files, whose folders' slate.toml count too.
    pub tests: Vec<PathBuf>,
}

#[derive(Debug, clap::Args)]
pub struct UpArgs {
    #[command(flatten)]
    pub project: ProjectArgs,
    /// How many instances, for runs with --parallel.
    #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u16).range(1..=crate::config::MAX_PARALLEL as i64))]
    pub count: u16,
    /// Show the app's window instead of keeping it hidden.
    #[arg(long)]
    pub shown: bool,
    #[command(flatten)]
    pub look: crate::look::LookArgs,
    /// The app and its arguments, after `--`, instead of app.path.
    #[arg(last = true, value_name = "APP")]
    pub app: Vec<String>,
}

#[derive(Debug, clap::Args)]
pub struct HealthArgs {
    /// Check this connection's app (from slate connect --as) instead of slate's instances.
    #[arg(long, value_name = "NAME")]
    pub to: Option<String>,
}

#[derive(Debug, clap::Args)]
pub struct CleanupArgs {
    /// Quit instances a run is using too.
    #[arg(long)]
    pub all: bool,
    /// Remove their data folders as well, so the next launch seeds afresh.
    #[arg(long)]
    pub data: bool,
}

#[derive(Debug, clap::Args)]
pub struct WatchArgs {
    pub id: String,
    #[arg(long)]
    pub owner: u32,
}

impl ProjectArgs {
    pub fn flags(&self) -> crate::config::Flags {
        crate::config::Flags { vars: self.vars.clone(), ..Default::default() }
    }
}

/// `slate config`.
pub fn config_command(args: &ConfigArgs) -> Result<(), String> {
    let flags = crate::config::Flags { env: args.env.clone(), ..args.project.flags() };
    let settings = crate::config::settings(args.project.config.as_deref(), &args.tests, &flags)?;
    println!("{}", crate::config::describe(&settings));
    Ok(())
}

/// `slate up`: launches instances to keep, or finds them running, so
/// runs reuse them.
pub fn up_command(args: &UpArgs) -> Result<(), String> {
    let flags = crate::config::Flags {
        app: args.app.clone(),
        look: args.look.look(),
        shown: args.shown.then_some(true),
        reuse: Some(true),
        ..args.project.flags()
    };
    let mut settings = crate::config::settings(args.project.config.as_deref(), &[], &flags)?;
    crate::builds::fetch_app(&mut settings.app).map_err(|problem| problem.to_string())?;
    let app = settings.app.ok_or("no app: give one after -- or set app.path in slate.toml")?.value;
    let want = Want { app, vars: settings.vars, timeout: Duration::from_millis(settings.launch.value) };
    let mut say = |text: &str| eprintln!("slate: {text}");
    let mut instances = Instances { dir: instances_dir()?, spawn: &mut System, watch: false, say: &mut say };
    let leases = instances.acquire(&want, usize::from(args.count), true)?;
    for lease in &leases {
        let record = &lease.record;
        println!("{} on port {} (pid {}): {}", record.id, record.port, record.pid, record.about);
    }
    Ok(())
}

/// `slate health`: whether each instance, or a connection's app, answers.
pub fn health_command(args: &HealthArgs) -> Result<(), String> {
    if let Some(name) = &args.to {
        let connection = crate::connect::Connection::load(&crate::connect::connections_dir()?, name)?;
        let info = Client::with_timeout(connection.port, &connection.token, HEALTH_TIMEOUT)
            .info()
            .map_err(|failure| format!("{name}: GET /info: {failure}"))
            .and_then(|info| check_protocol(info).map_err(|problem| format!("{name}: {problem}")))?;
        println!("{name}: answers on port {}: {}", connection.port, info.describe());
        return Ok(());
    }
    let all = health(None)?;
    if all.is_empty() {
        println!("no instances running; slate up or a run with reuse launches them");
        return Ok(());
    }
    let mut sick = 0;
    for Health { record, leased, answer } in &all {
        let using = if *leased { ", in use by a run" } else { "" };
        match answer {
            Ok(info) => println!(
                "{}: answers on port {} (pid {}{using}): {}",
                record.id,
                record.port,
                record.pid,
                info.describe()
            ),
            Err(problem) => {
                sick += 1;
                println!(
                    "{}: doesn't answer on port {} (pid {}{using}): {problem}",
                    record.id, record.port, record.pid
                );
            }
        }
    }
    match sick {
        0 => Ok(()),
        n => Err(format!("{n} of {} instances don't answer; slate cleanup quits them", all.len())),
    }
}

/// `slate cleanup`.
pub fn cleanup_command(args: &CleanupArgs) -> Result<(), String> {
    let done = cleanup(args.all, args.data)?;
    if done.is_empty() {
        println!("nothing to clean up");
    }
    for line in done {
        println!("{line}");
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::zombie_processes, reason = "the code under test stops these processes by pid, as it does apps")]
mod tests {
    use super::*;
    use crate::config::{Flags, Layer, Sources};
    use std::io::BufRead;
    use std::sync::{Arc, Mutex, MutexGuard};

    /// One test at a time picks ports and binds them, so two never get one.
    fn one_at_a_time() -> MutexGuard<'static, ()> {
        static PORTS: Mutex<()> = Mutex::new(());
        PORTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Starts `sleep` as the app and answers `GET /info` on its port for it,
    /// with the token it was given, unless `silent`.
    #[derive(Default)]
    struct FakeApps {
        plans: Vec<Plan>,
        silent: bool,
        /// Exits at once, saying so in its log.
        crash: bool,
    }

    impl Spawn for FakeApps {
        fn spawn(&mut self, plan: &Plan) -> Result<u32, String> {
            use std::os::unix::process::CommandExt;
            self.plans.push(plan.clone());
            if self.crash {
                std::fs::write(&plan.log, "panicked: no config\n").unwrap();
                let child = Command::new("true").process_group(0).spawn().unwrap();
                return Ok(child.id());
            }
            let child = Command::new("sleep").arg("60").process_group(0).spawn().unwrap();
            if !self.silent {
                let token = plan.env.iter().find(|(name, _)| name == ENV_TOKEN).unwrap().1.clone();
                serve_info(plan.port, token);
            }
            Ok(child.id())
        }
    }

    fn serve_info(port: u16, token: String) {
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut authorized = false;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                        break;
                    }
                    authorized |= line.to_ascii_lowercase().contains(&format!("bearer {token}"));
                }
                let (status, body) = match authorized {
                    true => (200, crate::fake::info(&[]).to_string()),
                    false => (401, r#"{"error": {"code": "unauthorized", "message": "no"}}"#.to_owned()),
                };
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(reply.as_bytes());
            }
        });
    }

    fn want(dir: &Path, extra: &str) -> Want {
        let text = format!(
            "[app]\npath = \"bin/hello\"\nargs = [\"--data\", \"${{data}}\", \"--user\", \"${{user}}\"]\nsize = \"800x600\"\nenv = {{ SLOT = \"${{slot}}\" }}\n[vars.user]\ndefault = \"ada\"\n{extra}"
        );
        let project = Layer { path: dir.join("slate.toml"), file: crate::config::File::parse(&text).unwrap() };
        let settings = Sources { test: None, project: Some(&project), folder: None, local: None, env: &|_| None }
            .resolve(&Flags::default())
            .unwrap();
        Want { app: settings.app.unwrap().value, vars: settings.vars, timeout: Duration::from_secs(5) }
    }

    fn instances<'a>(dir: &Path, spawn: &'a mut dyn Spawn, said: &'a mut dyn FnMut(&str)) -> Instances<'a> {
        Instances { dir: dir.join("instances"), spawn, watch: false, say: said }
    }

    fn env<'a>(plan: &'a Plan, name: &str) -> Option<&'a str> {
        plan.env.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }

    #[test]
    fn a_launch_gives_the_time_and_look_and_one_look_is_not_reused_for_another() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let mut apps = FakeApps::default();
        let mut say = |_: &str| {};
        let plain = want(dir.path(), "");
        // Shown apps get them too: they aren't part of SLATE=1.
        let mut set = want(dir.path(), "");
        set.app.shown = true;
        set.app.look.set(slate::look::Key::Zone, "UTC").unwrap();
        let _leases = instances(dir.path(), &mut apps, &mut say).acquire(&set, 1, false).unwrap();
        let plan = &apps.plans[0];
        assert_eq!(
            (env(plan, "SLATE_ZONE"), env(plan, "TZ"), env(plan, ENV_ENABLED)),
            (Some("UTC"), Some("UTC"), None)
        );
        let mut other = plain.clone();
        other.app.look.set(slate::look::Key::Appearance, "dark").unwrap();
        assert_ne!(other.key(), plain.key());
    }

    #[test]
    fn a_launch_gives_the_app_its_token_port_data_and_size_hidden() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let mut apps = FakeApps::default();
        let mut said = Vec::new();
        let mut say = |text: &str| said.push(text.to_owned());
        let want = want(dir.path(), "");
        let leases = instances(dir.path(), &mut apps, &mut say).acquire(&want, 2, false).unwrap();
        assert_eq!(leases.len(), 2);
        let plan = &apps.plans[0];
        let data = dir.path().join("instances").join(format!("{}.data", want.id(0).unwrap()));
        assert_eq!(plan.program, dir.path().join("bin/hello").display().to_string());
        assert_eq!(plan.args, ["--data", &data.display().to_string(), "--user", "ada"]);
        assert_eq!(plan.cwd, dir.path());
        assert_eq!(env(plan, ENV_PORT), Some(leases[0].record.port.to_string().as_str()));
        assert_eq!(env(plan, ENV_TOKEN), Some(leases[0].record.token.as_str()));
        assert_eq!((env(plan, ENV_ENABLED), env(plan, ENV_SIZE)), (Some("1"), Some("800x600")));
        assert_eq!(env(plan, ENV_DATA), Some(data.display().to_string().as_str()));
        let marked = marker(&dir.path().join("instances"), &want.id(0).unwrap());
        assert_eq!(env(plan, ENV_INSTANCE), Some(marked.as_str()));
        assert_eq!(leases[0].record.settings, want.settings().unwrap());
        assert_eq!((env(plan, "SLOT"), env(&apps.plans[1], "SLOT")), (Some("0"), Some("1")));
        assert!(data.is_dir());
        assert_ne!(leases[0].record.port, leases[1].record.port);
        assert_eq!(leases[0].record.about, "Example (com.example.app) 1.2.0, flutter on ios, release");
        let pids: Vec<u32> = leases.iter().map(|lease| lease.record.pid).collect();
        assert!(leases.iter().all(|lease| lease.record.alive() && !lease.reused));
        drop(leases);
        assert!(pids.iter().all(|pid| started(*pid).is_none()), "a run's own instances quit with it");
        assert!(Record::all(&dir.path().join("instances")).is_empty());
    }

    #[test]
    fn a_kept_instance_is_reused_while_it_answers() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let mut apps = FakeApps::default();
        let mut say = |_: &str| {};
        let want = want(dir.path(), "");
        let mut reuse = want.clone();
        reuse.app.reuse = true;
        let first = instances(dir.path(), &mut apps, &mut say).acquire(&reuse, 1, false).unwrap();
        let pid = first[0].record.pid;
        assert!(first[0].record.keep, "reuse keeps what it launches");
        drop(first);
        assert!(started(pid).is_some(), "kept after the run");
        let mut said = Vec::new();
        let mut say = |text: &str| said.push(text.to_owned());
        let again = instances(dir.path(), &mut apps, &mut say).acquire(&reuse, 2, false).unwrap();
        assert!(again[0].reused && again[0].record.pid == pid);
        assert!(!again[1].reused, "the second is launched");
        assert!(said[0].starts_with("reusing"), "{said:?}");
        assert_eq!(apps.plans.len(), 2);
        drop(again);
        // Without reuse, the kept one is quit and a fresh one launched.
        let fresh = instances(dir.path(), &mut apps, &mut |_| {}).acquire(&want, 1, false).unwrap();
        assert_ne!(fresh[0].record.pid, pid);
        assert!(started(pid).is_none());
        drop(fresh);
        let cleaned = forget_all(&dir.path().join("instances"));
        assert_eq!(cleaned.len(), 1, "the second kept one: {cleaned:?}");
    }

    /// Quits and forgets every instance in `dir`, strays left alone.
    fn forget_all(dir: &Path) -> Vec<String> {
        Record::all(dir)
            .into_iter()
            .map(|record| {
                record.quit();
                record.forget(dir);
                record.id
            })
            .collect()
    }

    #[test]
    fn an_instance_that_stops_answering_is_relaunched() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let mut want = want(dir.path(), "");
        want.app.reuse = true;
        let mut silent = FakeApps { silent: true, ..FakeApps::default() };
        want.timeout = Duration::from_millis(300);
        let problem = instances(dir.path(), &mut silent, &mut |_| {}).acquire(&want, 1, false).err().unwrap();
        assert!(problem.contains("didn't answer"), "{problem}");
        assert!(Record::all(&dir.path().join("instances")).iter().all(|record| !record.alive()));
        // A kept one whose server is gone: its process lives on, silent.
        let mut apps = FakeApps::default();
        want.timeout = Duration::from_secs(5);
        let leases = instances(dir.path(), &mut apps, &mut |_| {}).acquire(&want, 1, false).unwrap();
        let mut record = leases[0].record.clone();
        drop(leases);
        record.port = free_port().unwrap();
        record.save(&dir.path().join("instances")).unwrap();
        let mut said = Vec::new();
        let mut say = |text: &str| said.push(text.to_owned());
        let leases = instances(dir.path(), &mut apps, &mut say).acquire(&want, 1, false).unwrap();
        assert!(!leases[0].reused && leases[0].record.pid != record.pid);
        assert!(said[0].starts_with("relaunching"), "{said:?}");
        assert!(started(record.pid).is_none(), "the silent one is quit");
        record.pid = leases[0].record.pid;
        drop(leases);
        forget_all(&dir.path().join("instances"));
    }

    #[test]
    fn an_app_that_quits_at_once_shows_its_log() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let mut apps = FakeApps { crash: true, ..FakeApps::default() };
        let problem =
            instances(dir.path(), &mut apps, &mut |_| {}).acquire(&want(dir.path(), ""), 1, false).err().unwrap();
        assert!(problem.contains("quit before its server answered"), "{problem}");
        assert!(problem.contains("panicked: no config"), "{problem}");
    }

    #[test]
    fn a_lease_keeps_other_runs_off_an_instance() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let mut want = want(dir.path(), "");
        want.app.reuse = true;
        let mut apps = FakeApps::default();
        let mine = instances(dir.path(), &mut apps, &mut |_| {}).acquire(&want, 1, false).unwrap();
        let id = mine[0].record.id.clone();
        assert!(leased(&dir.path().join("instances"), &id));
        // Another run, while this one holds it, gets slot 1.
        let theirs = Arc::new(Mutex::new(None));
        let (path, want2, kept) = (dir.path().to_owned(), want.clone(), theirs.clone());
        std::thread::spawn(move || {
            let mut apps = FakeApps::default();
            let leases = instances(&path, &mut apps, &mut |_| {}).acquire(&want2, 1, false).unwrap();
            *kept.lock().unwrap() = Some(leases[0].record.slot);
            drop(leases);
        })
        .join()
        .unwrap();
        assert_eq!(*theirs.lock().unwrap(), Some(1));
        drop(mine);
        // A process other tests spawn at this moment may hold a copy of the
        // lock's descriptor until it execs: give it a moment.
        let start = Instant::now();
        while leased(&dir.path().join("instances"), &id) && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!leased(&dir.path().join("instances"), &id), "let go when dropped");
        forget_all(&dir.path().join("instances"));
    }

    #[test]
    fn a_dead_run_s_own_instances_are_quit_by_the_next() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let instances_dir = dir.path().join("instances");
        let sleeper = Command::new("sleep").arg("60").spawn().unwrap();
        let record = Record {
            id: "hello-x-0".into(),
            key: "x".into(),
            slot: 0,
            pid: sleeper.id(),
            started: started(sleeper.id()).unwrap(),
            port: 1,
            token: "t".into(),
            app: vec!["sleep".into()],
            keep: false,
            // No process has this pid.
            launched_by: 99_999_999,
            about: String::new(),
            settings: BTreeMap::new(),
            stuck: false,
        };
        record.save(&instances_dir).unwrap();
        let mut said = Vec::new();
        let mut say = |text: &str| said.push(text.to_owned());
        instances(dir.path(), &mut FakeApps::default(), &mut say).reap();
        assert!(said[0].contains("left by a run that ended"), "{said:?}");
        assert!(!record.alive());
        assert!(Record::all(&instances_dir).is_empty());
    }

    #[test]
    fn a_reused_pid_is_never_stopped() {
        let _one = one_at_a_time();
        let sleeper = Command::new("sleep").arg("60").spawn().unwrap();
        let record = Record {
            id: "a".into(),
            key: "k".into(),
            slot: 0,
            pid: sleeper.id(),
            started: "Thu Jan  1 00:00:00 1970".into(),
            port: 1,
            token: "t".into(),
            app: vec![],
            keep: true,
            launched_by: 1,
            about: String::new(),
            settings: BTreeMap::new(),
            stuck: false,
        };
        assert!(!record.alive());
        record.quit();
        assert!(started(sleeper.id()).is_some(), "another process with the same pid lives on");
        stop(sleeper.id());
    }

    #[test]
    fn a_kept_instance_launched_another_way_is_not_reused_and_says_what_differs() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let mut apps = FakeApps::default();
        let mut want = want(dir.path(), "");
        want.app.reuse = true;
        let first = instances(dir.path(), &mut apps, &mut |_| {}).acquire(&want, 1, false).unwrap();
        let pid = first[0].record.pid;
        drop(first);
        let mut bigger = want.clone();
        bigger.app.size = Some(slate::Size { width: 1024., height: 768. });
        let mut said = Vec::new();
        let mut say = |text: &str| said.push(text.to_owned());
        let fresh = instances(dir.path(), &mut apps, &mut say).acquire(&bigger, 1, false).unwrap();
        assert!(!fresh[0].reused && fresh[0].record.pid != pid);
        let expected = format!(
            "not reusing {} (pid {pid}), launched with other settings: size was 800x600, now 1024x768;",
            want.id(0).unwrap()
        );
        assert!(said[0].starts_with(&expected), "{said:?}");
        assert!(started(pid).is_some(), "the other one is left running");
        drop(fresh);
        // The same settings again: the first is reused, and nothing is said of the other.
        let mut said = Vec::new();
        let mut say = |text: &str| said.push(text.to_owned());
        let again = instances(dir.path(), &mut apps, &mut say).acquire(&want, 1, false).unwrap();
        assert!(again[0].reused && again[0].record.pid == pid);
        assert_eq!(said.len(), 1, "{said:?}");
        drop(again);
        // A record whose settings differ though its key matches is relaunched.
        let instances_dir = dir.path().join("instances");
        let mut record = Record::load(&instances_dir, &want.id(0).unwrap()).unwrap();
        record.settings.insert("zone".into(), "UTC".into());
        std::fs::remove_file(instances_dir.join(format!("{}.json", record.id))).unwrap();
        record.save(&instances_dir).unwrap();
        let mut said = Vec::new();
        let mut say = |text: &str| said.push(text.to_owned());
        let relaunched = instances(dir.path(), &mut apps, &mut say).acquire(&want, 1, false).unwrap();
        assert!(!relaunched[0].reused && started(pid).is_none());
        assert!(said[0].ends_with("it was launched with other settings: zone was UTC, now not set"), "{said:?}");
        drop(relaunched);
        assert_eq!(forget_all(&instances_dir).len(), 2);
    }

    #[test]
    fn an_instance_that_outlives_sigkill_is_never_reused() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let instances_dir = dir.path().join("instances");
        let mut apps = FakeApps::default();
        let mut want = want(dir.path(), "");
        want.app.reuse = true;
        let first = instances(dir.path(), &mut apps, &mut |_| {}).acquire(&want, 1, false).unwrap();
        let mut record = first[0].record.clone();
        drop(first);
        std::fs::remove_file(instances_dir.join(format!("{}.json", record.id))).unwrap();
        assert!(!record.retire_with(&instances_dir, |_| false), "it outlived SIGKILL");
        assert!(Record::load(&instances_dir, &record.id).unwrap().stuck);
        let mut said = Vec::new();
        let mut say = |text: &str| said.push(text.to_owned());
        let fresh = instances(dir.path(), &mut apps, &mut say).acquire(&want, 1, false).unwrap();
        assert!(!fresh[0].reused && fresh[0].record.slot == 1, "neither it nor its slot");
        let expected = format!("skipping {} (pid {}) outlived SIGKILL", record.id, record.pid);
        assert!(said[0].starts_with(&expected), "{said:?}");
        drop(fresh);
        instances(dir.path(), &mut apps, &mut |_| {}).reap();
        assert!(Record::load(&instances_dir, &record.id).is_some(), "kept while it runs");
        // Once it's gone, its record is forgotten and its slot used again.
        assert!(record.quit());
        let again = instances(dir.path(), &mut apps, &mut |_| {}).acquire(&want, 2, false).unwrap();
        let got: Vec<(bool, usize)> = again.iter().map(|lease| (lease.reused, lease.record.slot)).collect();
        assert_eq!(got, [(false, 0), (true, 1)]);
        drop(again);
        forget_all(&instances_dir);
    }

    /// A process for `cleanup_quits_strays_with_no_record` to find: the test
    /// binary is the user's own, so `ps` shows its environment.
    #[test]
    #[ignore = "started by another test"]
    fn a_stray() {
        if std::env::var_os("SLATE_TEST_STRAY").is_some() {
            std::thread::sleep(Duration::from_secs(60));
        }
    }

    fn stray(value: &str) -> std::process::Child {
        use std::os::unix::process::CommandExt;
        Command::new(std::env::current_exe().unwrap())
            .args(["launch::tests::a_stray", "--exact", "--ignored", "--test-threads=1"])
            .env("SLATE_TEST_STRAY", "1")
            .env(ENV_INSTANCE, value)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    #[test]
    fn cleanup_quits_strays_with_no_record() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let instances_dir = dir.path().join("instances");
        make_dir(&instances_dir).unwrap();
        let lost = stray(&marker(&instances_dir, "hello-1a2b3c4d5e-0"));
        // A run's instance: its record is there and it holds the lease.
        let held = stray(&marker(&instances_dir, "hello-1a2b3c4d5e-1"));
        let lock = try_lock(&instances_dir, "hello-1a2b3c4d5e-1").unwrap().unwrap();
        // Another SLATE_HOME's instance.
        let elsewhere = stray(&marker(&dir.path().join("other"), "hello-1a2b3c4d5e-0"));
        let pids = [lost.id(), held.id(), elsewhere.id()];
        let start = Instant::now();
        while crate::procs::marked(ENV_INSTANCE).iter().filter(|(pid, _)| pids.contains(pid)).count() < 3 {
            assert!(start.elapsed() < Duration::from_secs(10), "ps never showed their environment");
            std::thread::sleep(Duration::from_millis(50));
        }
        let record = Record {
            id: "hello-1a2b3c4d5e-1".into(),
            key: "1a2b3c4d5e".into(),
            slot: 1,
            pid: held.id(),
            started: started(held.id()).unwrap(),
            port: 1,
            token: "t".into(),
            app: vec!["hello".into()],
            keep: true,
            launched_by: std::process::id(),
            about: String::new(),
            settings: BTreeMap::new(),
            stuck: false,
        };
        record.save(&instances_dir).unwrap();
        let done = cleanup_in(&instances_dir, false, false).unwrap();
        assert_eq!(
            done,
            [
                format!("left hello-1a2b3c4d5e-1 (pid {}): a run is using it; --all quits it too", held.id()),
                format!("quit a stray process of hello-1a2b3c4d5e-0 (pid {}): it had no record", lost.id()),
            ]
        );
        assert!(started(lost.id()).is_none());
        assert!(started(held.id()).is_some() && started(elsewhere.id()).is_some());
        drop(lock);
        record.quit();
        stop(elsewhere.id());
    }

    #[test]
    fn a_sweep_leaves_what_has_a_record_and_what_isn_t_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let record = Record {
            id: "hello-k-0".into(),
            key: "k".into(),
            slot: 0,
            pid: 1,
            started: String::new(),
            port: 1,
            token: "t".into(),
            app: vec![],
            keep: true,
            launched_by: 1,
            about: String::new(),
            settings: BTreeMap::new(),
            stuck: true,
        };
        record.save(dir.path()).unwrap();
        let marked = [
            (u32::MAX - 1, marker(dir.path(), "hello-k-0")),
            (u32::MAX - 2, marker(Path::new("/elsewhere"), "hello-k-1")),
            (std::process::id(), marker(dir.path(), "hello-k-2")),
            (u32::MAX - 3, "hello-k-3".into()),
        ];
        assert!(sweep(dir.path(), true, &marked).is_empty());
    }

    #[test]
    fn seeds_copy_before_each_launch_or_once() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("seed");
        std::fs::create_dir_all(from.join("sub")).unwrap();
        std::fs::write(from.join("sub/notes.txt"), "seed").unwrap();
        let data = dir.path().join("x.data");
        let seed = |from: Option<&Seed>, id: &str| seed(from, dir.path(), id);
        let each = Seed { from: SeedFrom::Dir(from.clone()), copy: SeedCopy::Each };
        assert!(seed(Some(&each), "x").unwrap());
        std::fs::write(data.join("sub/notes.txt"), "changed").unwrap();
        std::fs::write(data.join("new.txt"), "").unwrap();
        assert!(seed(Some(&each), "x").unwrap());
        assert_eq!(std::fs::read_to_string(data.join("sub/notes.txt")).unwrap(), "seed");
        assert!(!data.join("new.txt").exists(), "fresh each time");
        let once = Seed { from: SeedFrom::Dir(from.clone()), copy: SeedCopy::Once };
        std::fs::write(data.join("sub/notes.txt"), "changed").unwrap();
        assert!(!seed(Some(&once), "x").unwrap());
        assert_eq!(std::fs::read_to_string(data.join("sub/notes.txt")).unwrap(), "changed", "kept");
        assert!(seed(Some(&once), "y").unwrap(), "copied the first time");
        let gone = Seed { from: SeedFrom::Dir(dir.path().join("nope")), copy: SeedCopy::Each };
        assert!(seed(Some(&gone), "y").unwrap_err().contains("isn't there"));
        assert!(!seed(None, "z").unwrap());
        assert!(dir.path().join("z.data").is_dir());
    }

    #[test]
    fn a_seed_keeps_links_and_changes_apart_from_its_source() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("seed");
        std::fs::create_dir_all(from.join("sub")).unwrap();
        std::fs::write(from.join("sub/notes.txt"), "seed").unwrap();
        std::os::unix::fs::symlink("sub/notes.txt", from.join("link")).unwrap();
        // A seed folder that's itself a link is followed.
        let linked = dir.path().join("linked");
        std::os::unix::fs::symlink(&from, &linked).unwrap();
        let each = Seed { from: SeedFrom::Dir(linked), copy: SeedCopy::Each };
        assert!(seed(Some(&each), dir.path(), "x").unwrap());
        let data = dir.path().join("x.data");
        assert!(data.symlink_metadata().unwrap().is_dir(), "a folder of its own, not a link");
        assert_eq!(std::fs::read_link(data.join("link")).unwrap(), Path::new("sub/notes.txt"));
        std::fs::write(data.join("sub/notes.txt"), "changed").unwrap();
        assert_eq!(std::fs::read_to_string(from.join("sub/notes.txt")).unwrap(), "seed");
        assert!(!dir.path().join("x.data.partial").exists());
    }

    #[test]
    fn a_golden_instance_seeds_others_while_it_is_not_running() {
        let _one = one_at_a_time();
        let dir = tempfile::tempdir().unwrap();
        let instances_dir = dir.path().join("instances");
        let mut apps = FakeApps::default();
        let mut golden = want(dir.path(), "");
        golden.app.reuse = true;
        let held = instances(dir.path(), &mut apps, &mut |_| {}).acquire(&golden, 1, false).unwrap();
        let id = held[0].record.id.clone();
        let record = held[0].record.clone();
        std::fs::write(instances_dir.join(format!("{id}.data/notes.txt")), "golden").unwrap();
        let from = Seed { from: SeedFrom::Instance(id.clone()), copy: SeedCopy::Each };

        let problem = seed(Some(&from), &instances_dir, "other").unwrap_err();
        assert!(problem.contains("in use by a run"), "{problem}");
        drop(held);
        // A process another test spawns may hold the lock until it execs.
        let start = Instant::now();
        while leased(&instances_dir, &id) && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let problem = seed(Some(&from), &instances_dir, "other").unwrap_err();
        assert!(problem.contains("is running"), "{problem}");
        assert!(!instances_dir.join("other.data").exists());

        record.quit();
        let mut seeded = want(dir.path(), &format!("[seed]\ninstance = \"{id}\"\n"));
        assert_ne!(seeded.id(0).unwrap(), id);
        seeded.app.reuse = false;
        let mut said = Vec::new();
        let mut say = |text: &str| said.push(text.to_owned());
        let leases = instances(dir.path(), &mut apps, &mut say).acquire(&seeded, 1, false).unwrap();
        let data = instances_dir.join(format!("{}.data", leases[0].record.id));
        assert_eq!(std::fs::read_to_string(data.join("notes.txt")).unwrap(), "golden");
        assert!(said.iter().any(|line| line.ends_with(&format!("from instance {id}"))), "{said:?}");
        drop(leases);

        let problem = seed(Some(&from), &instances_dir, &id).unwrap_err();
        assert!(problem.contains("from itself"), "{problem}");
        let gone = Seed { from: SeedFrom::Instance("nope".into()), copy: SeedCopy::Each };
        let problem = seed(Some(&gone), &instances_dir, "other").unwrap_err();
        assert!(problem.contains("no golden instance nope"), "{problem}");
    }

    #[test]
    fn a_taken_port_gives_way_to_a_free_one() {
        let _one = one_at_a_time();
        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = taken.local_addr().unwrap().port();
        let mut said = Vec::new();
        let picked = pick_port(Some(port), &mut |text| said.push(text.to_owned())).unwrap();
        assert_ne!(picked, port);
        assert_eq!(said, [format!("port {port} is taken; using {picked}")]);
        assert_ne!(pick_port(None, &mut |_| {}).unwrap(), 0);
    }

    #[test]
    fn the_key_follows_what_is_launched() {
        let dir = Path::new("/p");
        let base = want(dir, "");
        assert_eq!(base.key().unwrap(), want(dir, "").key().unwrap());
        assert!(base.id(3).unwrap().starts_with("hello-") && base.id(3).unwrap().ends_with("-3"));
        let mut other = base.clone();
        other.vars.0.get_mut("user").unwrap().value.as_mut().unwrap().value = "bob".into();
        assert_ne!(base.key().unwrap(), other.key().unwrap(), "a variable in the arguments changes it");
        let mut timeout = base.clone();
        timeout.timeout = Duration::from_secs(1);
        timeout.app.reuse = true;
        assert_eq!(base.key().unwrap(), timeout.key().unwrap(), "how it's run doesn't");
        assert_eq!(base.settings().unwrap(), timeout.settings().unwrap());
    }

    #[test]
    fn the_settings_name_each_thing_launched() {
        let dir = Path::new("/p");
        let base = want(dir, "");
        let settings = base.settings().unwrap();
        assert_eq!(
            settings.into_iter().collect::<Vec<_>>(),
            [
                ("app", "/p/bin/hello"),
                ("args", r#"["--data","${data}","--user","ada"]"#),
                ("env SLOT", "${slot}"),
                ("folder", "/p"),
                ("shown", "no"),
                ("size", "800x600"),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
        );
        let mut other = base.clone();
        other.app.size = None;
        other.app.shown = true;
        other.app.look.set(slate::look::Key::Zone, "UTC").unwrap();
        other.vars.0.get_mut("user").unwrap().value.as_mut().unwrap().value = "bob".into();
        assert_eq!(
            differences(&base.settings().unwrap(), &other.settings().unwrap()),
            [
                r#"args was ["--data","${data}","--user","ada"], now ["--data","${data}","--user","bob"]"#,
                "shown was no, now yes",
                "size was 800x600, now not set",
                "zone was not set, now UTC",
            ]
        );
    }
}
