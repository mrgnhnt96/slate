//! Named test environments, `[env.<name>]` in `slate.toml`
//! (`docs/environments.md`): the device and app a run uses, the state each
//! permission has to be in before the first test, and the needs the
//! environment provides to tests that say `needs a, b`.
//!
//! This file reads and checks an environment, keeps the record of what
//! setup did (`$SLATE_HOME/environments/<device>/<app id>.json`), compares
//! the two before the first test, and works out which tests a run's needs
//! skip. Setting the device up is done apart.
//!
//! ```toml
//! [env.first-launch]
//! device = { simulator = "iPhone 16" }
//! app = "com.example.app"
//! build = "build/ios/iphonesimulator/Runner.app"
//! permissions = { camera = "not-asked", notifications = "provisional", photos = "limited" }
//! reinstall = "if-needed"
//! provides = ["fresh-install", "camera-unasked"]
//! ```

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{Set, Source};
use crate::connect::Link;

pub mod build;
pub mod check;
pub mod permissions;
pub mod reinstall;

/// Slate's own need: the app was installed afresh by setup, and no test
/// that needs it has run since.
pub const FRESH_INSTALL: &str = "fresh-install";

/// A permission Slate knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Permission {
    Camera,
    Microphone,
    Photos,
    Location,
    Notifications,
    Contacts,
    Calendar,
    Bluetooth,
}

impl Permission {
    pub const ALL: [Permission; 8] = [
        Permission::Camera,
        Permission::Microphone,
        Permission::Photos,
        Permission::Location,
        Permission::Notifications,
        Permission::Contacts,
        Permission::Calendar,
        Permission::Bluetooth,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Permission::Camera => "camera",
            Permission::Microphone => "microphone",
            Permission::Photos => "photos",
            Permission::Location => "location",
            Permission::Notifications => "notifications",
            Permission::Contacts => "contacts",
            Permission::Calendar => "calendar",
            Permission::Bluetooth => "bluetooth",
        }
    }

    pub fn parse(name: &str) -> Result<Self, String> {
        Self::ALL.into_iter().find(|permission| permission.name() == name).ok_or_else(|| {
            let known: Vec<&str> = Self::ALL.iter().map(|permission| permission.name()).collect();
            format!("{name:?} isn't a permission slate knows; it's one of {}", known.join(", "))
        })
    }

    /// The Mac's `tccutil` service, when it has one.
    pub fn tccutil_service(self) -> Option<&'static str> {
        match self {
            Permission::Camera => Some("Camera"),
            Permission::Microphone => Some("Microphone"),
            Permission::Photos => Some("Photos"),
            Permission::Contacts => Some("AddressBook"),
            Permission::Calendar => Some("Calendar"),
            Permission::Bluetooth => Some("BluetoothAlways"),
            Permission::Location | Permission::Notifications => None,
        }
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The state an environment wants a permission in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum State {
    NotAsked,
    Granted,
    Denied,
    /// iOS notifications delivered quietly, never asked.
    Provisional,
    /// iOS photos: the ones the user picked.
    Limited,
}

impl State {
    pub const ALL: [State; 5] = [State::NotAsked, State::Granted, State::Denied, State::Provisional, State::Limited];

    pub fn name(self) -> &'static str {
        match self {
            State::NotAsked => "not-asked",
            State::Granted => "granted",
            State::Denied => "denied",
            State::Provisional => "provisional",
            State::Limited => "limited",
        }
    }

    pub fn parse(name: &str) -> Result<Self, String> {
        Self::ALL.into_iter().find(|state| state.name() == name).ok_or_else(|| {
            let known: Vec<&str> = Self::ALL.iter().map(|state| state.name()).collect();
            format!("{name:?} isn't a state; it's one of {}", known.join(", "))
        })
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The device a run uses: the ones `slate connect` takes. Written
/// `{ android = "<serial>" }` and so on, `{ mac = true }` for the Mac.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "DeviceFile", into = "DeviceFile")]
pub enum Device {
    /// An Android device or emulator, by its serial.
    Android(String),
    /// An iOS simulator, by its udid or name.
    Simulator(String),
    /// A real iPhone, by its udid.
    Ios(String),
    Mac,
}

impl TryFrom<DeviceFile> for Device {
    type Error = String;

    fn try_from(file: DeviceFile) -> Result<Self, String> {
        file.device()
    }
}

impl From<Device> for DeviceFile {
    fn from(device: Device) -> Self {
        match device {
            Device::Android(serial) => DeviceFile { android: Some(serial), ..Default::default() },
            Device::Simulator(device) => DeviceFile { simulator: Some(device), ..Default::default() },
            Device::Ios(udid) => DeviceFile { ios: Some(udid), ..Default::default() },
            Device::Mac => DeviceFile { mac: Some(true), ..Default::default() },
        }
    }
}

impl Device {
    /// The folder the device's records go in: its kind and its id, with
    /// anything but letters, digits, `-`, `_` and `.` made a `_`.
    pub fn folder(&self) -> String {
        let (kind, id) = match self {
            Device::Android(serial) => ("android", serial.as_str()),
            Device::Simulator(device) => ("simulator", device.as_str()),
            Device::Ios(udid) => ("ios", udid.as_str()),
            Device::Mac => return "mac".into(),
        };
        let id: String =
            id.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
        format!("{kind}-{id}")
    }
}

impl fmt::Display for Device {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Device::Android(serial) => write!(f, "{{ android = {serial:?} }}"),
            Device::Simulator(device) => write!(f, "{{ simulator = {device:?} }}"),
            Device::Ios(udid) => write!(f, "{{ ios = {udid:?} }}"),
            Device::Mac => write!(f, "{{ mac = true }}"),
        }
    }
}

/// `device = { … }` as written: exactly one of these.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DeviceFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub simulator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ios: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<bool>,
}

impl DeviceFile {
    fn device(&self) -> Result<Device, String> {
        const SAYS: &str = "device is one of { android = \"<serial>\" }, { simulator = \"<udid or name>\" }, \
                            { ios = \"<udid>\" } or { mac = true }";
        let mut found = Vec::new();
        if let Some(serial) = &self.android {
            found.push(Device::Android(serial.clone()));
        }
        if let Some(device) = &self.simulator {
            found.push(Device::Simulator(device.clone()));
        }
        if let Some(udid) = &self.ios {
            found.push(Device::Ios(udid.clone()));
        }
        match self.mac {
            Some(true) => found.push(Device::Mac),
            Some(false) => return Err(format!("{SAYS}: mac = false names none")),
            None => {}
        }
        match found.as_slice() {
            [device] => match device {
                Device::Android(id) | Device::Simulator(id) | Device::Ios(id) if id.trim().is_empty() => {
                    Err(format!("{SAYS}: {device} names none"))
                }
                _ => Ok(device.clone()),
            },
            [] => Err(SAYS.into()),
            _ => Err(format!("{SAYS}, only one")),
        }
    }
}

/// When Slate may delete the app and install it again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Reinstall {
    #[default]
    Never,
    /// When nothing cheaper reaches a state, or for `fresh-install`.
    IfNeeded,
}

impl Reinstall {
    pub fn name(self) -> &'static str {
        match self {
            Reinstall::Never => "never",
            Reinstall::IfNeeded => "if-needed",
        }
    }
}

/// One `[env.<name>]` table, as written in `slate.toml` or
/// `slate.local.toml`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EnvFile {
    pub device: Option<DeviceFile>,
    pub app: Option<String>,
    pub build: Option<String>,
    pub permissions: Option<BTreeMap<String, String>>,
    pub reinstall: Option<Reinstall>,
    pub provides: Option<Vec<String>>,
}

impl EnvFile {
    /// What one table can be wrong in by itself, said with the table's
    /// name. What takes both files (a device or app left out, a state the
    /// device can't have) is checked once they're put together.
    pub fn check(&self, name: &str) -> Result<(), String> {
        check_name(name).map_err(|problem| format!("[env.{name}]: {problem}"))?;
        let at = |key: &str, problem: String| format!("env.{name}.{key}: {problem}");
        if let Some(device) = &self.device {
            device.device().map_err(|problem| at("device", problem))?;
        }
        if let Some(app) = &self.app
            && app.trim().is_empty()
        {
            return Err(at("app", "it's the app's package or bundle id, not empty".into()));
        }
        if let Some(build) = &self.build
            && build.trim().is_empty()
        {
            return Err(at("build", "it's the .apk, .app or .ipa to install, not empty".into()));
        }
        permissions(self.permissions.as_ref().unwrap_or(&BTreeMap::new()))
            .map_err(|problem| at("permissions", problem))?;
        for need in self.provides.iter().flatten() {
            check_name(need).map_err(|problem| at("provides", problem))?;
        }
        Ok(())
    }
}

/// The permissions table read: each name known, each state one the
/// permission can have anywhere.
fn permissions(table: &BTreeMap<String, String>) -> Result<BTreeMap<Permission, State>, String> {
    let mut read = BTreeMap::new();
    for (name, state) in table {
        let permission = Permission::parse(name)?;
        let state = State::parse(state).map_err(|problem| format!("{name}: {problem}"))?;
        match state {
            State::Provisional if permission != Permission::Notifications => {
                return Err(format!("{name}: provisional is for notifications only"));
            }
            State::Limited if permission != Permission::Photos => {
                return Err(format!("{name}: limited is for photos only"));
            }
            _ => {}
        }
        read.insert(permission, state);
    }
    Ok(read)
}

/// An environment's name, or a need: letters, digits, `-` and `_`, as a tag.
fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("{name:?} should be letters, digits, - and _, like a tag"));
    }
    Ok(())
}

/// An environment, its tables from `slate.toml` and `slate.local.toml` put
/// together, each key with where it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Environment {
    pub name: String,
    pub device: Set<Device>,
    pub app: Set<String>,
    /// Read from the folder of the file that gave it, or an https URL as
    /// written, fetched at setup.
    pub build: Option<Set<PathBuf>>,
    pub permissions: Set<BTreeMap<Permission, State>>,
    pub reinstall: Set<Reinstall>,
    pub provides: Set<Vec<String>>,
}

/// A table and the file it's in.
pub struct Table<'a> {
    pub path: &'a Path,
    pub env: &'a EnvFile,
}

impl Environment {
    /// Puts `project`'s table and `local`'s together, a key in `local`
    /// winning, and checks what takes both.
    pub fn resolve(name: &str, project: Table, local: Option<Table>) -> Result<Self, String> {
        let tables: Vec<&Table> = local.iter().chain([&project]).collect();
        let pick = |get: &dyn Fn(&EnvFile) -> bool| tables.iter().find(|table| get(table.env)).copied();
        let from = |table: &Table| Source::File(table.path.to_owned());
        let wants = |key: &str| format!("env {name}: {key} is required: say which in [env.{name}]");
        let device = pick(&|env| env.device.is_some()).ok_or_else(|| wants("device"))?;
        let device = Set {
            value: device
                .env
                .device
                .as_ref()
                .expect("picked")
                .device()
                .map_err(|problem| format!("env {name}: {problem}"))?,
            from: from(device),
        };
        let app = pick(&|env| env.app.is_some()).ok_or_else(|| wants("app"))?;
        let app = Set { value: app.env.app.clone().expect("picked"), from: from(app) };
        let build = pick(&|env| env.build.is_some()).map(|table| {
            let dir = table.path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let build = table.env.build.as_deref().expect("picked");
            // A URL is fetched when setup installs it (`build::up`).
            let value = if crate::builds::is_url(build) {
                PathBuf::from(build)
            } else {
                crate::config::absolute(&dir.join(build))
            };
            Set { value, from: from(table) }
        });
        let permissions = match pick(&|env| env.permissions.is_some()) {
            Some(table) => Set {
                value: permissions(table.env.permissions.as_ref().expect("picked"))
                    .map_err(|problem| format!("env {name}: {problem}"))?,
                from: from(table),
            },
            None => Set { value: BTreeMap::new(), from: Source::Default },
        };
        let reinstall = pick(&|env| env.reinstall.is_some()).map_or(
            Set { value: Reinstall::Never, from: Source::Default },
            |table| Set { value: table.env.reinstall.expect("picked"), from: from(table) },
        );
        let provides =
            pick(&|env| env.provides.is_some()).map_or(Set { value: Vec::new(), from: Source::Default }, |table| Set {
                value: table.env.provides.clone().expect("picked"),
                from: from(table),
            });
        let env = Self { name: name.to_owned(), device, app, build, permissions, reinstall, provides };
        env.check()?;
        Ok(env)
    }

    /// What only the whole environment shows.
    fn check(&self) -> Result<(), String> {
        let name = &self.name;
        if let Device::Android(_) = self.device.value {
            for (permission, state) in &self.permissions.value {
                if matches!(state, State::Provisional | State::Limited) {
                    return Err(format!(
                        "env {name}: {permission} = {state:?} is iOS only, and the device is Android",
                        state = state.name()
                    ));
                }
            }
        }
        if self.provides.value.iter().any(|need| need == FRESH_INSTALL) && self.reinstall.value != Reinstall::IfNeeded {
            return Err(format!(
                "env {name}: it provides {FRESH_INSTALL}, which takes a reinstall: add reinstall = \"if-needed\""
            ));
        }
        if self.provides.value.iter().any(|need| need == FRESH_INSTALL)
            && let Some(cannot) = reinstall::cannot(self)
        {
            return Err(format!("env {name}: it provides {FRESH_INSTALL}, which takes a reinstall, and {cannot}"));
        }
        Ok(())
    }

    /// The permissions this environment's device can't be set to, each
    /// with why. Setup puts them in the record's `not_applied`, and the run
    /// stops before the first test.
    pub fn will_not_apply(&self) -> Vec<(Permission, String)> {
        const MAC: &str = "the Mac reaches not-asked only, through tccutil";
        match self.device.value {
            Device::Mac => self
                .permissions
                .value
                .iter()
                .filter(|(permission, state)| **state != State::NotAsked || permission.tccutil_service().is_none())
                .map(|(permission, _)| (*permission, MAC.to_owned()))
                .collect(),
            _ => Vec::new(),
        }
    }

    /// Where the record of this environment's device and app is kept, in
    /// `home` (`$SLATE_HOME`).
    pub fn record_path(&self, home: &Path) -> PathBuf {
        record_path(home, &self.device.value, &self.app.value)
    }

    /// `slate config --env`: every key and where it came from.
    pub fn describe(&self) -> String {
        let mut lines = vec![format!("env {}", self.name)];
        let mut line = |key: &str, value: String, from: &Source| lines.push(format!("  {key:<12} {value}  ({from})"));
        line("device", self.device.value.to_string(), &self.device.from);
        line("app", self.app.value.clone(), &self.app.from);
        match &self.build {
            Some(build) => line("build", build.value.display().to_string(), &build.from),
            None => line("build", "none: use what's installed".into(), &Source::Default),
        }
        if self.permissions.value.is_empty() {
            line("permissions", "none: leave each as it is".into(), &self.permissions.from);
        }
        for (permission, state) in &self.permissions.value {
            line("permission", format!("{permission} = {state}"), &self.permissions.from);
        }
        line("reinstall", self.reinstall.value.name().into(), &self.reinstall.from);
        let provides = if self.provides.value.is_empty() { "nothing".into() } else { self.provides.value.join(", ") };
        line("provides", provides, &self.provides.from);
        for (permission, why) in self.will_not_apply() {
            lines.push(format!("  won't apply  {permission}: {why}"));
        }
        lines.join("\n")
    }
}

/// The record's copy in a run's folder.
pub const OUT_NAME: &str = "environment.json";

/// Whether a saved connection (`slate connect`) is to `env`'s device and
/// app, said as what to connect to when it isn't. A simulator is matched by
/// the udid or name both were given, as written.
pub fn matches(env: &Environment, link: &Link) -> Result<(), String> {
    let (device, app) = (&env.device.value, &env.app.value);
    let wants = || format!("the env's device is {device} and its app {app}");
    let (reached, id) = match link {
        Link::Android { serial: Some(serial), package, .. } => (Device::Android(serial.clone()), Some(package)),
        Link::Android { serial: None, .. } => {
            return Err(format!("the connection names no device: {}: slate connect --serial", wants()));
        }
        Link::Simulator { device: reached, .. }
            if reached == "booted" && !matches!(device, Device::Simulator(id) if id == "booted") =>
        {
            return Err(format!(
                "the connection is to whichever simulator is booted: {}: slate connect --device",
                wants()
            ));
        }
        Link::Simulator { device, bundle, .. } => (Device::Simulator(device.clone()), Some(bundle)),
        Link::Ios { udid, bundle, .. } => (Device::Ios(udid.clone()), Some(bundle)),
        // A Mac connection doesn't say which app it is.
        Link::Mac { .. } => (Device::Mac, None),
    };
    if &reached != device {
        return Err(format!("the connection is to {reached}, and {}", wants()));
    }
    if let Some(id) = id
        && id != app
    {
        return Err(format!("the connection is to {id}, and {}", wants()));
    }
    Ok(())
}

/// `<home>/environments/<device>/<app id>.json`.
pub fn record_path(home: &Path, device: &Device, app: &str) -> PathBuf {
    let app: String =
        app.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect();
    home.join("environments").join(device.folder()).join(format!("{app}.json"))
}

/// What setup did, written for the run to compare before the first test.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// The environment it was written for.
    pub env: String,
    pub device: Device,
    /// What the device calls itself: `ro.product.model`, the simulator's or
    /// the iPhone's name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub app: RecordApp,
    /// The build setup installed, or found installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<RecordBuild>,
    /// When setup wrote it, RFC 3339.
    pub written: String,
    /// The fresh install setup made, when it made one.
    #[serde(default)]
    pub fresh_install: Option<FreshInstall>,
    /// What a reinstall did to the iOS keychain: `kept`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keychain: Option<String>,
    #[serde(default)]
    pub permissions: BTreeMap<Permission, Applied>,
    #[serde(default)]
    pub not_applied: Vec<NotApplied>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordApp {
    pub id: String,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub build: Option<String>,
}

/// The environment's build, as setup last saw it on the device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RecordBuild {
    pub path: PathBuf,
    /// The build's SHA-256, which tells a new build with the same version
    /// and build number from the installed one. None on the Mac, where
    /// nothing is installed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FreshInstall {
    /// When, RFC 3339.
    pub installed: String,
    /// Why setup reinstalled: each permission only a reinstall reached, or
    /// `fresh-install`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The test that needed it and ran, using it up.
    pub used_by: Option<String>,
}

/// A permission setup reached.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    pub wanted: State,
    /// The state it's in, as setup read it last.
    pub state: String,
    /// How setup got it there: `reinstall`, `app request`, `already`, ….
    pub how: String,
}

/// A permission setup didn't reach, and why.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NotApplied {
    pub permission: Permission,
    pub wanted: State,
    /// The state it's in instead.
    pub state: String,
    pub reason: String,
}

impl Record {
    /// The record at `path`, or `None` when there's none.
    pub fn read(path: &Path) -> Result<Option<Self>, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                serde_json::from_str(&text).map(Some).map_err(|error| format!("reading {}: {error}", path.display()))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(format!("reading {}: {error}", path.display())),
        }
    }

    /// Writes it to `path`, making its folder.
    pub fn write(&self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|error| format!("making {}: {error}", dir.display()))?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|error| error.to_string())?;
        std::fs::write(path, text + "\n").map_err(|error| format!("writing {}: {error}", path.display()))
    }

    /// How `env`, on `device` (the one the run reached), differs from this
    /// record: one line each, empty when they agree. A permission setup
    /// didn't reach is a difference.
    pub fn differences(&self, env: &Environment, device: &Device) -> Vec<String> {
        let mut found = Vec::new();
        if self.env != env.name {
            found.push(format!("the record is env {}'s", self.env));
        }
        if &self.device != device {
            found.push(format!("device: the record's is {}, the run's is {device}", self.device));
        }
        if self.app.id != env.app.value {
            found.push(format!("app: the record's is {}, the env's is {}", self.app.id, env.app.value));
        }
        for (permission, wanted) in &env.permissions.value {
            if let Some(missed) = self.not_applied.iter().find(|missed| missed.permission == *permission) {
                if missed.wanted != *wanted {
                    found.push(format!("{permission}: setup wanted {}, the env wants {wanted}", missed.wanted));
                } else {
                    found.push(format!("{permission}: wanted {wanted}, is {}: {}", missed.state, missed.reason));
                }
                continue;
            }
            match self.permissions.get(permission) {
                None => found.push(format!("{permission}: wanted {wanted}, and the record doesn't have it")),
                Some(applied) if applied.wanted != *wanted => {
                    found.push(format!("{permission}: setup wanted {}, the env wants {wanted}", applied.wanted));
                }
                Some(applied) if applied.state != wanted.name() => {
                    found.push(format!("{permission}: wanted {wanted}, is {}", applied.state));
                }
                Some(_) => {}
            }
        }
        // One the env doesn't name any more, setup still couldn't reach.
        for missed in self.not_applied.iter().filter(|missed| !env.permissions.value.contains_key(&missed.permission)) {
            found.push(format!(
                "{}: wanted {}, is {}: {}",
                missed.permission, missed.wanted, missed.state, missed.reason
            ));
        }
        found
    }

    /// The fresh install's state, for the run's needs.
    pub fn fresh(&self) -> Fresh {
        match &self.fresh_install {
            None => Fresh::None,
            Some(FreshInstall { used_by: Some(test), .. }) => Fresh::UsedBy(test.clone()),
            Some(FreshInstall { used_by: None, .. }) => Fresh::Unused,
        }
    }
}

/// Why no test runs: `env` and its record differ in `lines`.
pub fn stop_message(env: &str, record: &Record, lines: &[String]) -> String {
    let only_missed = lines.len() == record.not_applied.len()
        && record
            .not_applied
            .iter()
            .all(|missed| lines.iter().any(|line| line.starts_with(&format!("{}: wanted", missed.permission))));
    let said = if only_missed { "not applied" } else { "the device isn't as the env says" };
    let mut text = format!("env {env}: {said}, so no test ran:");
    for line in lines {
        text.push_str("\n  ");
        text.push_str(line);
    }
    text
}

/// Where the record's fresh install is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fresh {
    /// Setup made none.
    None,
    Unused,
    /// Used up by this test.
    UsedBy(String),
}

/// What a run provides to its tests' needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Provided {
    /// The run's `--env`, `None` without one.
    pub env: Option<String>,
    pub provides: Vec<String>,
    pub fresh: Fresh,
}

impl Provided {
    /// A run without `--env`: no need is met.
    pub fn nothing() -> Self {
        Self { env: None, provides: Vec::new(), fresh: Fresh::None }
    }

    /// Why `need` isn't met, or `None` when it is. `fresh-install` is met
    /// here while there's an unused fresh install; who uses it is the plan's.
    fn missing(&self, need: &str) -> Option<String> {
        let Some(env) = &self.env else {
            return Some(format!("needs {need}, which a run without --env doesn't provide"));
        };
        if !self.provides.iter().any(|provided| provided == need) {
            return Some(format!("needs {need}, which env {env} doesn't provide"));
        }
        if need == FRESH_INSTALL {
            return match &self.fresh {
                Fresh::Unused => None,
                Fresh::UsedBy(test) => Some(format!("needs {FRESH_INSTALL}, used up by {test:?}")),
                Fresh::None => Some(format!("needs {FRESH_INSTALL}, and env {env}'s setup made none")),
            };
        }
        None
    }
}

/// Which tests a run plays, in what order, and which its needs skip.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// The tests to play, by their place in the run: the one that uses the
    /// fresh install first.
    pub play: Vec<usize>,
    /// The tests skipped, each with why: `needs camera-unasked, which env
    /// first-launch doesn't provide`.
    pub skipped: Vec<(usize, String)>,
    /// The test that uses the fresh install up.
    pub fresh: Option<usize>,
}

/// Works out the plan for tests of these names and needs, in run order.
pub fn plan(tests: &[(&str, &[String])], provided: &Provided) -> Plan {
    let mut plan = Plan::default();
    for (index, (_, needs)) in tests.iter().enumerate() {
        if let Some(why) = needs.iter().find_map(|need| provided.missing(need)) {
            plan.skipped.push((index, why));
            continue;
        }
        if needs.iter().any(|need| need == FRESH_INSTALL) {
            if let Some(first) = plan.fresh {
                plan.skipped.push((index, format!("needs {FRESH_INSTALL}, used up by {:?}", tests[first].0)));
                continue;
            }
            plan.fresh = Some(index);
            plan.play.insert(0, index);
            continue;
        }
        plan.play.push(index);
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    fn table(text: &str) -> EnvFile {
        toml::from_str(text).unwrap()
    }

    fn resolve(name: &str, project: &str, local: Option<&str>) -> Result<Environment, String> {
        let (project, local) = (table(project), local.map(table));
        project.check(name)?;
        let project = Table { path: Path::new("/p/slate.toml"), env: &project };
        let local = local.as_ref().map(|env| Table { path: Path::new("/p/slate.local.toml"), env });
        Environment::resolve(name, project, local)
    }

    const FIRST_LAUNCH: &str = r#"
        device = { simulator = "iPhone 16" }
        app = "com.example.app"
        build = "build/Runner.app"
        permissions = { camera = "not-asked", notifications = "provisional", photos = "limited" }
        reinstall = "if-needed"
        provides = ["fresh-install", "camera-unasked"]
    "#;

    #[test]
    fn an_environment_reads_every_key() {
        let env = resolve("first-launch", FIRST_LAUNCH, None).unwrap();
        assert_eq!(env.device.value, Device::Simulator("iPhone 16".into()));
        assert_eq!(env.app.value, "com.example.app");
        assert_eq!(env.build.unwrap().value, PathBuf::from("/p/build/Runner.app"), "read from the file's folder");
        let url = FIRST_LAUNCH.replace("build/Runner.app", "https://x.com/Runner.app.zip");
        let fetched = resolve("first-launch", &url, None).unwrap();
        assert_eq!(fetched.build.unwrap().value, PathBuf::from("https://x.com/Runner.app.zip"), "a URL as written");
        assert_eq!(env.permissions.value[&Permission::Notifications], State::Provisional);
        assert_eq!(env.permissions.value.len(), 3);
        assert_eq!(env.reinstall.value, Reinstall::IfNeeded);
        assert_eq!(env.provides.value, ["fresh-install", "camera-unasked"]);
        let bare = resolve("a", "device = { android = \"emulator-5554\" }\napp = \"x\"", None).unwrap();
        assert_eq!((bare.reinstall.value, bare.reinstall.from), (Reinstall::Never, Source::Default));
        assert!(bare.build.is_none() && bare.permissions.value.is_empty() && bare.provides.value.is_empty());
        let mac = resolve("m", "device = { mac = true }\napp = \"com.x\"", None).unwrap();
        assert_eq!(mac.device.value, Device::Mac);
    }

    #[test]
    fn a_wrong_table_says_what_is_wrong() {
        let said = |text: &str| resolve("e", text, None).unwrap_err();
        let device = "device = { android = \"s\" }\napp = \"x\"\n";
        assert!(said("app = \"x\"").contains("device is required"));
        assert!(said("device = { mac = true }").contains("app is required"));
        assert!(said("device = {}\napp = \"x\"").contains("one of { android"));
        assert!(said("device = { android = \"a\", ios = \"b\" }\napp = \"x\"").contains("only one"));
        assert!(said("device = { mac = false }\napp = \"x\"").contains("names none"));
        assert!(said(&format!("{device}permissions = {{ microfone = \"granted\" }}")).contains("camera, microphone"));
        assert!(said(&format!("{device}permissions = {{ camera = \"allowed\" }}")).contains("not-asked, granted"));
        assert!(said(&format!("{device}permissions = {{ camera = \"provisional\" }}")).contains("notifications only"));
        assert!(said(&format!("{device}permissions = {{ camera = \"limited\" }}")).contains("photos only"));
        assert!(said(&format!("{device}permissions = {{ photos = \"limited\" }}")).contains("iOS only"));
        assert!(said(&format!("{device}provides = [\"fresh-install\"]")).contains("reinstall = \"if-needed\""));
        let fresh = "provides = [\"fresh-install\"]\nreinstall = \"if-needed\"\napp = \"x\"\n";
        assert!(
            said(&format!("{fresh}device = {{ ios = \"U\" }}")).ends_with("a reinstall on a real iPhone needs build")
        );
        assert!(said(&format!("{fresh}device = {{ mac = true }}")).ends_with("the Mac installs nothing to reinstall"));
        assert!(resolve("e", &format!("{fresh}device = {{ ios = \"U\" }}\nbuild = \"b.ipa\""), None).is_ok());
        assert!(resolve("e", &format!("{fresh}device = {{ simulator = \"S\" }}"), None).is_ok(), "copied out");
        assert!(resolve("e", &format!("{fresh}device = {{ android = \"s\" }}"), None).is_ok(), "pulled");
        assert!(said(&format!("{device}provides = [\"a b\"]")).contains("letters, digits"));
        assert!(resolve("a.b", device, None).unwrap_err().contains("[env.a.b]"));
        assert!(toml::from_str::<EnvFile>("color = 1").unwrap_err().to_string().contains("color"));
        assert!(toml::from_str::<EnvFile>("reinstall = \"always\"").unwrap_err().to_string().contains("if-needed"));
    }

    #[test]
    fn the_local_table_wins_key_by_key() {
        let local =
            "device = { simulator = \"MINE\" }\nbuild = \"mine/Runner.app\"\nreinstall = \"never\"\nprovides = []";
        let env = resolve("first-launch", FIRST_LAUNCH, Some(local)).unwrap();
        let local_path = Source::File("/p/slate.local.toml".into());
        assert_eq!(env.device, Set { value: Device::Simulator("MINE".into()), from: local_path.clone() });
        assert_eq!(env.build.unwrap().from, local_path);
        assert_eq!(env.app.from, Source::File("/p/slate.toml".into()));
        assert_eq!(env.permissions.value.len(), 3, "the project's permissions stand");
        assert_eq!(env.reinstall.value, Reinstall::Never);
        // The local file can fill what the project file leaves.
        let env = resolve("p", "app = \"x\"", Some("device = { ios = \"0000-1\" }")).unwrap();
        assert_eq!(env.device.value, Device::Ios("0000-1".into()));
    }

    #[test]
    fn a_mac_reaches_not_asked_only_through_tccutil() {
        let env = resolve(
            "mac",
            "device = { mac = true }\napp = \"com.x\"\npermissions = { camera = \"not-asked\", photos = \"granted\", location = \"not-asked\" }",
            None,
        )
        .unwrap();
        let wont: Vec<Permission> = env.will_not_apply().into_iter().map(|(permission, _)| permission).collect();
        assert_eq!(wont, [Permission::Photos, Permission::Location]);
        assert!(env.describe().contains("won't apply  photos: the Mac reaches not-asked only, through tccutil"));
        assert!(resolve("f", FIRST_LAUNCH, None).unwrap().will_not_apply().is_empty());
    }

    #[test]
    fn describe_says_where_each_key_came_from() {
        let env = resolve("first-launch", FIRST_LAUNCH, Some("device = { simulator = \"MINE\" }")).unwrap();
        let text = env.describe();
        assert!(text.contains("device       { simulator = \"MINE\" }  (/p/slate.local.toml)"), "{text}");
        assert!(text.contains("permission   camera = not-asked  (/p/slate.toml)"), "{text}");
        assert!(text.contains("provides     fresh-install, camera-unasked  (/p/slate.toml)"), "{text}");
    }

    fn record(env: &Environment) -> Record {
        Record {
            env: env.name.clone(),
            device: env.device.value.clone(),
            model: None,
            app: RecordApp { id: env.app.value.clone(), version: Some("1.2.0".into()), build: Some("15".into()) },
            build: None,
            written: "2026-12-15T14:02:11Z".into(),
            fresh_install: Some(FreshInstall {
                installed: "2026-12-15T14:01:40Z".into(),
                reason: Some(
                    "notifications wanted provisional: simctl privacy has no notifications service to reset it".into(),
                ),
                used_by: None,
            }),
            keychain: Some("kept".into()),
            permissions: env
                .permissions
                .value
                .iter()
                .map(|(permission, state)| {
                    (*permission, Applied { wanted: *state, state: state.name().into(), how: "reinstall".into() })
                })
                .collect(),
            not_applied: Vec::new(),
        }
    }

    #[test]
    fn a_record_reads_as_the_docs_write_it_and_back() {
        let text = r#"{
          "env": "first-launch",
          "device": { "simulator": "10C58C88" },
          "app": { "id": "com.example.app", "version": "1.2.0", "build": "15" },
          "written": "2026-12-15T14:02:11Z",
          "fresh_install": {
            "installed": "2026-12-15T14:01:40Z",
            "reason": "notifications wanted provisional: simctl privacy has no notifications service to reset it",
            "used_by": null
          },
          "keychain": "kept",
          "permissions": {
            "camera": { "wanted": "not-asked", "state": "not-asked", "how": "reinstall" },
            "notifications": { "wanted": "provisional", "state": "provisional", "how": "reinstall, app request" },
            "photos": { "wanted": "limited", "state": "limited", "how": "reinstall, app request, tapped Limit Access…, closed the picker by relaunching the app" }
          },
          "not_applied": []
        }"#;
        let read: Record = serde_json::from_str(text).unwrap();
        assert_eq!(read.device, Device::Simulator("10C58C88".into()));
        assert_eq!(read.permissions[&Permission::Photos].wanted, State::Limited);
        assert_eq!(read.fresh(), Fresh::Unused);
        assert!(read.fresh_install.as_ref().unwrap().reason.as_ref().unwrap().starts_with("notifications wanted"));
        let dir = tempfile::tempdir().unwrap();
        let path = record_path(dir.path(), &Device::Mac, "com.x/y");
        assert!(path.ends_with("environments/mac/com.x_y.json"), "{}", path.display());
        assert_eq!(Record::read(&path).unwrap(), None);
        read.write(&path).unwrap();
        assert_eq!(Record::read(&path).unwrap(), Some(read));
        let mac: Record = serde_json::from_str(
            &serde_json::to_string(&Record {
                device: Device::Mac,
                ..record(&resolve("f", FIRST_LAUNCH, None).unwrap())
            })
            .unwrap(),
        )
        .unwrap();
        assert_eq!(mac.device, Device::Mac);
        assert_eq!(Device::Simulator("iPhone 16".into()).folder(), "simulator-iPhone_16");
    }

    #[test]
    fn a_record_that_matches_has_no_differences() {
        let env = resolve("first-launch", FIRST_LAUNCH, None).unwrap();
        assert_eq!(record(&env).differences(&env, &env.device.value), Vec::<String>::new());
    }

    #[test]
    fn every_difference_is_named() {
        let env = resolve("first-launch", FIRST_LAUNCH, None).unwrap();
        let mut other = record(&env);
        other.env = "old".into();
        other.app.id = "com.other".into();
        other.permissions.get_mut(&Permission::Camera).unwrap().state = "granted".into();
        other.permissions.get_mut(&Permission::Photos).unwrap().wanted = State::Granted;
        other.permissions.remove(&Permission::Notifications);
        let found = other.differences(&env, &Device::Simulator("UDID".into()));
        assert_eq!(
            found,
            [
                "the record is env old's",
                "device: the record's is { simulator = \"iPhone 16\" }, the run's is { simulator = \"UDID\" }",
                "app: the record's is com.other, the env's is com.example.app",
                "camera: wanted not-asked, is granted",
                "photos: setup wanted granted, the env wants limited",
                "notifications: wanted provisional, and the record doesn't have it",
            ]
        );
        assert!(
            stop_message("first-launch", &other, &found)
                .starts_with("env first-launch: the device isn't as the env says, so no test ran:\n  the record")
        );
    }

    #[test]
    fn a_permission_not_applied_stops_the_run_with_its_reason() {
        let env =
            resolve("iphone", "device = { ios = \"U\" }\napp = \"x\"\npermissions = { camera = \"not-asked\" }", None)
                .unwrap();
        let mut record = record(&env);
        record.permissions.clear();
        record.not_applied.push(NotApplied {
            permission: Permission::Camera,
            wanted: State::NotAsked,
            state: "granted".into(),
            reason: "a real iPhone has no tool to reset it, and reinstall is never".into(),
        });
        let found = record.differences(&env, &env.device.value);
        assert_eq!(
            found,
            ["camera: wanted not-asked, is granted: a real iPhone has no tool to reset it, and reinstall is never"]
        );
        assert_eq!(
            stop_message("iphone", &record, &found),
            "env iphone: not applied, so no test ran:\n  camera: wanted not-asked, is granted: a real iPhone has no tool to reset it, and reinstall is never"
        );
    }

    #[test]
    fn a_connection_is_matched_to_the_env_s_device_and_app() {
        let env = resolve("e", "device = { simulator = \"iPhone 16\" }\napp = \"com.x\"", None).unwrap();
        let simulator = |device: &str, bundle: &str| Link::Simulator {
            device: device.into(),
            bundle: bundle.into(),
            launched: true,
        };
        assert_eq!(matches(&env, &simulator("iPhone 16", "com.x")), Ok(()));
        assert!(
            matches(&env, &simulator("iPhone 15", "com.x"))
                .unwrap_err()
                .starts_with("the connection is to { simulator = \"iPhone 15\" }")
        );
        assert!(matches(&env, &simulator("iPhone 16", "com.y")).unwrap_err().starts_with("the connection is to com.y"));
        assert!(matches(&env, &simulator("booted", "com.x")).unwrap_err().contains("slate connect --device"));
        let android = resolve("a", "device = { android = \"emu-1\" }\napp = \"com.x\"", None).unwrap();
        let link = |serial: Option<&str>| Link::Android {
            serial: serial.map(Into::into),
            package: "com.x".into(),
            launched: true,
        };
        assert_eq!(matches(&android, &link(Some("emu-1"))), Ok(()));
        assert!(matches(&android, &link(None)).unwrap_err().contains("--serial"));
        let mac = resolve("m", "device = { mac = true }\napp = \"com.x\"", None).unwrap();
        assert_eq!(matches(&mac, &Link::Mac { app_pid: None }), Ok(()));
        assert!(matches(&mac, &link(Some("emu-1"))).is_err());
    }

    fn needs(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn a_run_without_env_skips_every_test_with_a_need() {
        let (plain, scan) = (needs(&[]), needs(&["camera-unasked"]));
        let plan = plan(&[("a", &plain), ("b", &scan)], &Provided::nothing());
        assert_eq!(plan.play, [0]);
        assert_eq!(plan.skipped, [(1, "needs camera-unasked, which a run without --env doesn't provide".to_owned())]);
    }

    #[test]
    fn needs_the_env_doesn_t_provide_skip_their_tests() {
        let provided =
            Provided { env: Some("first-launch".into()), provides: needs(&["camera-unasked"]), fresh: Fresh::None };
        let (met, unmet) = (needs(&["camera-unasked"]), needs(&["camera-unasked", "signed-in"]));
        let plan = plan(&[("a", &met), ("b", &unmet)], &provided);
        assert_eq!(plan.play, [0]);
        assert_eq!(plan.skipped, [(1, "needs signed-in, which env first-launch doesn't provide".to_owned())]);
    }

    #[test]
    fn the_fresh_install_goes_to_the_first_test_that_needs_it_and_plays_first() {
        let provided = Provided {
            env: Some("first-launch".into()),
            provides: needs(&[FRESH_INSTALL, "camera-unasked"]),
            fresh: Fresh::Unused,
        };
        let (plain, fresh) = (needs(&[]), needs(&[FRESH_INSTALL, "camera-unasked"]));
        let tests = [("plain", plain.as_slice()), ("asks first", &fresh), ("asks again", &fresh)];
        let plan = plan(&tests, &provided);
        assert_eq!(plan.play, [1, 0], "the fresh install's test plays before every other");
        assert_eq!(plan.fresh, Some(1));
        assert_eq!(plan.skipped, [(2, "needs fresh-install, used up by \"asks first\"".to_owned())]);
        let used = Provided { fresh: Fresh::UsedBy("last run's".into()), ..provided.clone() };
        assert_eq!(super::plan(&tests, &used).skipped[0].1, "needs fresh-install, used up by \"last run's\"");
        let none = Provided { fresh: Fresh::None, ..provided };
        assert_eq!(
            super::plan(&tests, &none).skipped[0].1,
            "needs fresh-install, and env first-launch's setup made none"
        );
    }
}
