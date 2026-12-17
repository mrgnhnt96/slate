//! An environment's device and build (`docs/environments.md`, "Builds and
//! devices"): setup checks that the device the environment names is there
//! and ready, and installs its `build` over the app when the device has
//! another one.
//!
//! Slate never boots a simulator, starts an emulator or deletes the app
//! here. An install that would replace the app rather than update it (signed
//! with another key, or older than the installed one) loses the app's data,
//! so it's a reinstall, and setup stops before it and says so.
//!
//! Whether the device has the build already is told by a SHA-256 of the
//! build: the hash of the installed APK on Android, or else the hash the
//! record kept when setup last installed it, with the installed app's
//! version and build number unchanged since.
//!
//! A build in any format is made ready for the device by `install.rs`: an
//! archive unpacked, an `.ipa` or iPhone build made one the simulator
//! installs, an `.aab` made the device's APKs. The hash is always the build's
//! as given.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{Device, Environment, Record, RecordApp, RecordBuild, Reinstall};
use crate::builds::{self, Cache};
use crate::config::Set;
use crate::connect::Tools;
use crate::install::{self, Build, Kind, Maker};

/// Why setup stops before the first test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The device or the app can't be reached: exit 3, as for any launch.
    Unreachable(String),
    /// Not an environment this device and app can have: exit 4.
    Refused(String),
}

impl From<Stop> for crate::report::Exit {
    fn from(stop: Stop) -> Self {
        match stop {
            Stop::Unreachable(why) => Self::connect(why),
            Stop::Refused(why) => Self::config(why),
        }
    }
}

/// The device and app setup found, and what it did with the build.
#[derive(Clone, Debug, PartialEq)]
pub struct Ready {
    /// What the device calls itself: Android's `ro.product.model`, the
    /// simulator's name, the iPhone's name.
    pub model: Option<String>,
    /// The app on the device, after any install.
    pub app: RecordApp,
    pub build: Option<RecordBuild>,
    /// Whether setup installed the build.
    pub installed: bool,
}

impl Ready {
    /// `previous` with what setup found written in, or a new record when
    /// there's none. The permissions a previous record has stay as they are:
    /// they're setting the permissions' to change.
    pub fn record(&self, env: &Environment, previous: Option<Record>, written: String) -> Record {
        let mut record = previous.unwrap_or_else(|| Record {
            env: env.name.clone(),
            device: env.device.value.clone(),
            model: None,
            app: self.app.clone(),
            build: None,
            written: written.clone(),
            fresh_install: None,
            keychain: None,
            permissions: Default::default(),
            not_applied: Vec::new(),
        });
        record.env = env.name.clone();
        record.device = env.device.value.clone();
        record.model = self.model.clone();
        record.app = self.app.clone();
        record.build = self.build.clone();
        record.written = written;
        record
    }
}

/// Checks `env`'s device and installs its build when the device has
/// another, `previous` being the record of the last setup on this device
/// and app. A build that's a URL is fetched into the cache in `$SLATE_HOME`.
pub fn up(env: &Environment, previous: Option<&Record>, tools: &mut dyn Tools) -> Result<Ready, Stop> {
    up_from(env, previous, tools, Cache::home)
}

/// [`up`], a URL build fetched into the cache `cache` gives, and an archive
/// unpacked there.
fn up_from(
    env: &Environment,
    previous: Option<&Record>,
    tools: &mut dyn Tools,
    cache: impl Fn() -> Result<Cache, String>,
) -> Result<Ready, Stop> {
    let run = |tools: &mut dyn Tools| {
        let fetched = fetched(env, &cache)?;
        Setup { env: fetched.as_ref().unwrap_or(env), previous, tools, cache: &cache }.run()
    };
    run(tools).map_err(|stop| match stop {
        Stop::Unreachable(why) => Stop::Unreachable(format!("env {}: {why}", env.name)),
        Stop::Refused(why) => Stop::Refused(format!("env {}: {why}", env.name)),
    })
}

/// `env` with its build, when that's a URL, the file fetched into the
/// cache; `None` when it isn't one.
fn fetched(env: &Environment, cache: &dyn Fn() -> Result<Cache, String>) -> Result<Option<Environment>, Stop> {
    let Some(build) = &env.build else {
        return Ok(None);
    };
    let url = build.value.to_string_lossy();
    if !builds::is_url(&url) {
        return Ok(None);
    }
    let local = cache().map_err(Stop::Refused)?.local(&url).map_err(Stop::from)?;
    let mut env = env.clone();
    env.build = Some(Set { value: local, from: build.from.clone() });
    Ok(Some(env))
}

impl From<builds::Problem> for Stop {
    fn from(problem: builds::Problem) -> Self {
        match problem {
            builds::Problem::Unreachable(why) => Self::Unreachable(why),
            builds::Problem::Refused(why) => Self::Refused(why),
        }
    }
}

struct Setup<'a> {
    env: &'a Environment,
    previous: Option<&'a Record>,
    tools: &'a mut dyn Tools,
    /// The builds cache, which archives are unpacked into.
    cache: &'a dyn Fn() -> Result<Cache, String>,
}

/// An app's id and numbers, from its `Info.plist` or the device.
#[derive(Clone, Debug, Default, PartialEq)]
struct Numbers {
    id: Option<String>,
    /// `versionName`, `CFBundleShortVersionString`.
    version: Option<String>,
    /// `versionCode`, `CFBundleVersion`.
    build: Option<String>,
}

impl Setup<'_> {
    fn run(mut self) -> Result<Ready, Stop> {
        let device = self.env.device.value.clone();
        match &device {
            Device::Android(serial) => {
                let model = self.android_device(serial)?;
                self.android(serial, model)
            }
            Device::Simulator(name) => {
                let (udid, model) = self.simulator_device(name)?;
                self.simulator(&udid, model)
            }
            Device::Ios(udid) => {
                let model = self.iphone_device(udid)?;
                self.iphone(udid, model)
            }
            Device::Mac => self.mac(),
        }
    }

    fn app(&self) -> &str {
        &self.env.app.value
    }

    fn build(&self) -> Option<&Path> {
        self.env.build.as_ref().map(|build| build.value.as_path())
    }

    fn run_tool(&mut self, program: &str, args: &[&str]) -> Result<String, String> {
        self.tools.run(program, &words(args), &[])
    }

    /// The app the device has, when the environment names no build.
    fn installed_only(&self, installed: Option<Numbers>, model: Option<String>) -> Result<Ready, Stop> {
        let Some(installed) = installed else {
            return Err(Stop::Unreachable(format!(
                "{} isn't installed on {}, and the env names no build to install",
                self.app(),
                self.env.device.value
            )));
        };
        Ok(Ready { model, app: self.record_app(installed), build: None, installed: false })
    }

    fn record_app(&self, numbers: Numbers) -> RecordApp {
        RecordApp { id: self.app().to_owned(), version: numbers.version, build: numbers.build }
    }

    /// The build made ready for `device`: unpacked, converted, as it needs.
    fn open(&mut self, device: &install::Device) -> Result<Build, Stop> {
        let given = self.build().expect("asked with a build").to_owned();
        let builds = (self.cache)().map_err(Stop::Refused)?.dir().to_owned();
        Maker::new(builds, &mut *self.tools).open(&given, device).map_err(Stop::from)
    }

    /// Installs the build made ready for `device`.
    fn install(&mut self, build: &Build, device: &install::Device) -> Result<(), String> {
        let builds = (self.cache)()?.dir().to_owned();
        let installed = Maker::new(builds, &mut *self.tools).install(build, device);
        for note in &build.notes {
            eprintln!("slate: env {}: note: {note}", self.env.name);
        }
        installed
    }

    /// Whether the previous setup installed this build, and the device's app
    /// still has the numbers it had then.
    fn installed_before(&self, hash: &str, installed: &Numbers) -> bool {
        self.previous.is_some_and(|record| {
            record.build.as_ref().and_then(|build| build.sha256.as_deref()) == Some(hash)
                && record.app.version == installed.version
                && record.app.build == installed.build
        })
    }

    /// Stops an install that would replace the app rather than update it.
    fn replaces(&self, build: &Path, why: &str) -> Stop {
        let then = match self.env.reinstall.value {
            Reinstall::Never => "and reinstall is never",
            Reinstall::IfNeeded => "and setup doesn't reinstall for a build yet",
        };
        Stop::Refused(format!(
            "installing {} would replace {} rather than update it: {why}. That deletes the app's data and \
             permissions, which is a reinstall, {then}",
            build.display(),
            self.app()
        ))
    }

    /// Stops an install of a build older than the installed app.
    fn downgrade(&self, build: &Path, built: &Numbers, installed: &Numbers) -> Result<(), Stop> {
        match (&built.build, &installed.build) {
            (Some(new), Some(old)) if older(new, old) => {
                Err(self.replaces(build, &format!("its build number {new} is older than the installed {old}")))
            }
            _ => Ok(()),
        }
    }

    /// Stops a build of another app.
    fn same_app(&self, build: &Path, built: &Numbers) -> Result<(), Stop> {
        match &built.id {
            Some(id) if id != self.app() => {
                Err(Stop::Refused(format!("build {} is {id}, and the env's app is {}", build.display(), self.app())))
            }
            _ => Ok(()),
        }
    }

    /// An `Info.plist`'s id and numbers, read with `plutil`.
    fn plist(&mut self, path: &Path) -> Result<Numbers, String> {
        let path = path.to_string_lossy();
        let json = self.run_tool("plutil", &["-convert", "json", "-o", "-", &path])?;
        let plist: Value = serde_json::from_str(&json).map_err(|error| format!("reading {path}: {error}"))?;
        let text = |key: &str| plist[key].as_str().map(str::to_owned);
        Ok(Numbers {
            id: text("CFBundleIdentifier"),
            version: text("CFBundleShortVersionString"),
            build: text("CFBundleVersion"),
        })
    }

    // Android.

    fn adb(&mut self, serial: &str, args: &[&str]) -> Result<String, String> {
        let all: Vec<&str> = ["-s", serial].into_iter().chain(args.iter().copied()).collect();
        self.run_tool("adb", &all)
    }

    /// The device's model, once `adb` has it ready.
    fn android_device(&mut self, serial: &str) -> Result<Option<String>, Stop> {
        let device = &self.env.device.value;
        let state = self.adb(serial, &["get-state"]).map_err(|why| {
            Stop::Unreachable(format!(
                "{device} isn't connected: adb doesn't have it ({why}). Slate doesn't start emulators"
            ))
        })?;
        if state.trim() != "device" {
            return Err(Stop::Unreachable(format!("{device} is {}, not ready for adb", state.trim())));
        }
        let model = self.adb(serial, &["shell", "getprop", "ro.product.model"]).ok();
        Ok(model.map(|model| model.trim().to_owned()).filter(|model| !model.is_empty()))
    }

    /// The installed app's numbers from `dumpsys package`, `None` when it
    /// isn't installed.
    fn android_installed(&mut self, serial: &str) -> Result<Option<Numbers>, Stop> {
        let app = self.app().to_owned();
        let dumped = self
            .adb(serial, &["shell", "dumpsys", "package", &app])
            .map_err(|why| Stop::Unreachable(format!("reading {app} on the device: {why}")))?;
        Ok(dumpsys_numbers(&dumped, &app))
    }

    /// The SHA-256 of the installed APK, when the device can tell.
    fn android_installed_hash(&mut self, serial: &str) -> Option<String> {
        let app = self.app().to_owned();
        let paths = self.adb(serial, &["shell", "pm", "path", &app]).ok()?;
        let base = paths.lines().find_map(|line| line.trim().strip_prefix("package:"))?.to_owned();
        let summed = self.adb(serial, &["shell", "sha256sum", &base]).ok()?;
        let hash = summed.split_whitespace().next()?.to_ascii_lowercase();
        (hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit())).then_some(hash)
    }

    fn android(&mut self, serial: &str, model: Option<String>) -> Result<Ready, Stop> {
        let installed = self.android_installed(serial)?;
        if self.build().is_none() {
            return self.installed_only(installed, model);
        }
        let device = install::Device::Android(Some(serial.to_owned()));
        let build = self.open(&device)?;
        let hash = build.sha256.clone();
        if let Some(installed) = &installed {
            // The device hashes its APK, which is the build's own APK only
            // when the build is one: an .aab's and .apks's are made for it.
            let on_device = (build.kind == Kind::Apk).then(|| self.android_installed_hash(serial)).flatten();
            let same = match on_device {
                Some(on_device) if build.path == build.given => on_device == hash,
                Some(on_device) => hash_of(&build.path).is_ok_and(|apk| apk == on_device),
                None => self.installed_before(&hash, installed),
            };
            if same {
                return Ok(self.ready(model, installed.clone(), build.given, hash, false));
            }
        }
        if let Err(why) = self.install(&build, &device) {
            return Err(if why.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE") {
                self.replaces(&build.given, "it's signed with another key than the installed app")
            } else if why.contains("INSTALL_FAILED_VERSION_DOWNGRADE") {
                self.replaces(&build.given, "it's older than the installed app")
            } else {
                install::refused_install(&build, &device, &why).into()
            });
        }
        let installed = self.android_installed(serial)?.unwrap_or_default();
        Ok(self.ready(model, installed, build.given, hash, true))
    }

    fn ready(&self, model: Option<String>, app: Numbers, build: PathBuf, hash: String, installed: bool) -> Ready {
        Ready {
            model,
            app: self.record_app(app),
            build: Some(RecordBuild { path: build, sha256: Some(hash) }),
            installed,
        }
    }

    // The iOS simulator.

    /// The booted simulator's udid and name.
    fn simulator_device(&mut self, device: &str) -> Result<(String, Option<String>), Stop> {
        let listed = self
            .run_tool("xcrun", &["simctl", "list", "devices", "-j"])
            .map_err(|why| Stop::Unreachable(format!("listing the simulators: {why}")))?;
        let (udid, name) = booted_simulator(&listed, device)?;
        Ok((udid, Some(name)))
    }

    fn simulator(&mut self, udid: &str, model: Option<String>) -> Result<Ready, Stop> {
        let app = self.app().to_owned();
        let container = self.run_tool("xcrun", &["simctl", "get_app_container", udid, &app, "app"]).ok();
        let installed = match container.map(|path| path.trim().to_owned()).filter(|path| !path.is_empty()) {
            Some(path) => Some(self.plist(&Path::new(&path).join("Info.plist")).map_err(Stop::Unreachable)?),
            None => None,
        };
        if self.build().is_none() {
            return self.installed_only(installed, model);
        }
        let device = install::Device::Simulator(udid.to_owned());
        let build = self.open(&device)?;
        let hash = build.sha256.clone();
        let built = self.plist(&build.path.join("Info.plist")).map_err(Stop::Refused)?;
        self.same_app(&build.given, &built)?;
        if let Some(installed) = &installed {
            if self.installed_before(&hash, installed) {
                return Ok(self.ready(model, installed.clone(), build.given, hash, false));
            }
            self.downgrade(&build.given, &built, installed)?;
        }
        self.install(&build, &device).map_err(|why| Stop::from(install::refused_install(&build, &device, &why)))?;
        Ok(self.ready(model, built, build.given, hash, true))
    }

    // A real iPhone.

    /// The phone's name, once it's connected and paired.
    fn iphone_device(&mut self, udid: &str) -> Result<Option<String>, Stop> {
        let listed = self
            .run_tool("xcrun", &["devicectl", "list", "devices", "-q", "--json-output", "-"])
            .map_err(|why| Stop::Unreachable(format!("listing the iPhones: {why}")))?;
        connected_iphone(&listed, udid).map(Some)
    }

    /// The installed app's numbers from `devicectl device info apps`.
    fn iphone_installed(&mut self, udid: &str) -> Result<Option<Numbers>, Stop> {
        let app = self.app().to_owned();
        let listed = self
            .run_tool(
                "xcrun",
                &[
                    "devicectl",
                    "device",
                    "info",
                    "apps",
                    "--device",
                    udid,
                    "--bundle-id",
                    &app,
                    "-q",
                    "--json-output",
                    "-",
                ],
            )
            .map_err(|why| Stop::Unreachable(format!("reading {app} on the iPhone: {why}")))?;
        Ok(iphone_app(&listed, &app))
    }

    fn iphone(&mut self, udid: &str, model: Option<String>) -> Result<Ready, Stop> {
        let installed = self.iphone_installed(udid)?;
        if self.build().is_none() {
            return self.installed_only(installed, model);
        }
        let device = install::Device::Iphone(udid.to_owned());
        let build = self.open(&device)?;
        let hash = build.sha256.clone();
        // An .ipa's Info.plist is zipped inside it: its numbers are read
        // from the phone once it's installed.
        let built = if build.kind == Kind::App {
            let built = self.plist(&build.path.join("Info.plist")).map_err(Stop::Refused)?;
            self.same_app(&build.given, &built)?;
            Some(built)
        } else {
            None
        };
        if let Some(installed) = &installed {
            if self.installed_before(&hash, installed) {
                return Ok(self.ready(model, installed.clone(), build.given, hash, false));
            }
            if let Some(built) = &built {
                self.downgrade(&build.given, built, installed)?;
            }
        }
        if let Err(why) = self.install(&build, &device) {
            const SIGNED: [&str; 3] = ["MismatchedApplicationIdentifierEntitlement", "signer", "signature"];
            return Err(if SIGNED.iter().any(|said| why.contains(said)) {
                self.replaces(&build.given, &format!("it's signed differently from the installed app ({why})"))
            } else {
                install::refused_install(&build, &device, &why).into()
            });
        }
        let installed = match self.iphone_installed(udid)? {
            Some(installed) => installed,
            None => built.unwrap_or_default(),
        };
        Ok(self.ready(model, installed, build.given, hash, true))
    }

    // The Mac: `build` is the app to launch, nothing is installed. An
    // `.app`, or a `.zip`, `.tar.gz` or `.dmg` of one, is its executable,
    // with the build's hash; any other file is the program itself.

    fn mac(&mut self) -> Result<Ready, Stop> {
        let app = RecordApp { id: self.app().to_owned(), version: None, build: None };
        let Some(build) = self.build() else {
            return Ok(Ready { model: None, app, build: None, installed: false });
        };
        let build = if Kind::of(build).is_some() {
            let build = self.open(&install::Device::Mac)?;
            RecordBuild { path: build.path, sha256: Some(build.sha256) }
        } else if build.exists() {
            RecordBuild { path: build.to_owned(), sha256: None }
        } else {
            return Err(Stop::Refused(format!("build {} isn't there: build the app first", build.display())));
        };
        Ok(Ready { model: None, app, build: Some(build), installed: false })
    }
}

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

/// `versionCode=15 minSdk=21 …` and `versionName=1.2.0` under the app's
/// `Package [<app>]` in `dumpsys package <app>`.
fn dumpsys_numbers(dumped: &str, app: &str) -> Option<Numbers> {
    let start = dumped.find(&format!("Package [{app}]"))?;
    let rest = &dumped[start..];
    let field = |key: &str| {
        rest.split_whitespace()
            .find_map(|word| word.strip_prefix(key))
            .map(str::to_owned)
            .filter(|value| !value.is_empty())
    };
    Some(Numbers { id: Some(app.to_owned()), version: field("versionName="), build: field("versionCode=") })
}

/// The udid and name of the booted simulator `device` names, by udid or
/// name. Slate doesn't boot one.
pub(crate) fn booted_simulator(listed: &str, device: &str) -> Result<(String, String), Stop> {
    let listed: Value =
        serde_json::from_str(listed).map_err(|error| Stop::Unreachable(format!("simctl list devices -j: {error}")))?;
    let all: Vec<&Value> = listed["devices"]
        .as_object()
        .map(|runtimes| runtimes.values().filter_map(Value::as_array).flatten().collect())
        .unwrap_or_default();
    let text = |each: &Value, key: &str| each[key].as_str().unwrap_or_default().to_owned();
    let named: Vec<&Value> = match all.iter().find(|each| text(each, "udid").eq_ignore_ascii_case(device)) {
        Some(by_udid) => vec![by_udid],
        None => all.iter().copied().filter(|each| text(each, "name") == device).collect(),
    };
    let booted: Vec<&Value> = named.iter().copied().filter(|each| text(each, "state") == "Booted").collect();
    match (booted.as_slice(), named.as_slice()) {
        ([one], _) => Ok((text(one, "udid"), text(one, "name"))),
        ([], []) => Err(Stop::Unreachable(format!(
            "simctl has no simulator {device}; a real iPhone is device = {{ ios = \"<udid>\" }}"
        ))),
        ([], _) => Err(Stop::Unreachable(format!(
            "simulator {device} isn't booted, and Slate doesn't boot simulators: boot it, then run again"
        ))),
        (many, _) => {
            let udids: Vec<String> = many.iter().map(|each| text(each, "udid")).collect();
            Err(Stop::Refused(format!(
                "{} booted simulators are named {device} ({}): name one by its udid",
                many.len(),
                udids.join(", ")
            )))
        }
    }
}

/// The name of the iPhone `udid` in `devicectl list devices`, once it's
/// paired and reachable.
pub(crate) fn connected_iphone(listed: &str, udid: &str) -> Result<String, Stop> {
    let listed: Value =
        serde_json::from_str(listed).map_err(|error| Stop::Unreachable(format!("devicectl list devices: {error}")))?;
    let found = listed["result"]["devices"].as_array().and_then(|devices| {
        devices.iter().find(|device| {
            device["hardwareProperties"]["udid"].as_str().is_some_and(|each| each.eq_ignore_ascii_case(udid))
        })
    });
    let Some(found) = found else {
        return Err(Stop::Unreachable(format!(
            "devicectl has no iPhone {udid}: plug it in and pair it; a simulator is device = {{ simulator = \"<udid>\" }}"
        )));
    };
    let name = found["deviceProperties"]["name"].as_str().unwrap_or(udid).to_owned();
    let connection = &found["connectionProperties"];
    if connection["pairingState"].as_str().is_some_and(|state| state != "paired") {
        return Err(Stop::Unreachable(format!("{name} ({udid}) isn't paired with this Mac")));
    }
    if connection["tunnelState"].as_str() == Some("unavailable") {
        return Err(Stop::Unreachable(format!("{name} ({udid}) isn't connected: plug it in or bring it near")));
    }
    Ok(name)
}

/// The app's numbers in `devicectl device info apps`, `None` when the phone
/// doesn't have it.
fn iphone_app(listed: &str, app: &str) -> Option<Numbers> {
    let listed: Value = serde_json::from_str(listed).ok()?;
    let found = listed["result"]["apps"].as_array()?.iter().find(|each| each["bundleIdentifier"] == app)?;
    let text = |key: &str| found[key].as_str().map(str::to_owned);
    Some(Numbers { id: Some(app.to_owned()), version: text("version"), build: text("bundleVersion") })
}

/// Whether build number `new` is older than `old`, both dotted numbers.
/// Numbers that aren't aren't compared.
fn older(new: &str, old: &str) -> bool {
    let parts = |text: &str| text.split('.').map(|part| part.parse::<u64>().ok()).collect::<Option<Vec<u64>>>();
    let (Some(mut new), Some(mut old)) = (parts(new), parts(old)) else {
        return false;
    };
    let length = new.len().max(old.len());
    new.resize(length, 0);
    old.resize(length, 0);
    new < old
}

/// The SHA-256 of a file, or of a folder (an `.app`): each file's path in
/// it, then its contents, in the order of their paths.
pub fn hash(path: &Path) -> Result<String, String> {
    hash_of(path)
}

fn hash_of(path: &Path) -> Result<String, String> {
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let read = |path: &Path| std::fs::read(path).map_err(|error| format!("reading {}: {error}", path.display()));
    if path.is_dir() {
        let mut files = Vec::new();
        walk(path, Path::new(""), &mut files)?;
        files.sort();
        for (inside, link) in files {
            context.update(inside.to_string_lossy().as_bytes());
            context.update(&[0]);
            let content = match link {
                Some(target) => target.to_string_lossy().into_owned().into_bytes(),
                None => read(&path.join(&inside))?,
            };
            context.update(&(content.len() as u64).to_le_bytes());
            context.update(&content);
        }
    } else {
        context.update(&read(path)?);
    }
    Ok(context.finish().as_ref().iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Every file under `root/inside`, by its path inside `root`, with a
/// symbolic link's target.
fn walk(root: &Path, inside: &Path, files: &mut Vec<(PathBuf, Option<PathBuf>)>) -> Result<(), String> {
    let dir = root.join(inside);
    let entries = std::fs::read_dir(&dir).map_err(|error| format!("reading {}: {error}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("reading {}: {error}", dir.display()))?;
        let path = inside.join(entry.file_name());
        let kind = entry.file_type().map_err(|error| format!("reading {}: {error}", path.display()))?;
        if kind.is_symlink() {
            let target = std::fs::read_link(entry.path()).map_err(|error| error.to_string())?;
            files.push((path, Some(target)));
        } else if kind.is_dir() {
            walk(root, &path, files)?;
        } else {
            files.push((path, None));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
